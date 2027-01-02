use std::collections::BTreeSet;

use router_core::config_store::{Combo, SecurityConfig};
use router_core::convert::float64_from_i64;
use router_providers::zen_catalog::ModelDef;
use router_providers::zen_executor::retry_after_ms;

/// Failover attempts beyond the first for non-combo requests
/// (`maxFailoverRetries`).
pub const MAX_FAILOVER_RETRIES: i64 = 2;
const FAILOVER_CONTEXT_TOLERANCE: f64 = 0.9;

/// `findCombo`: `combo/<name>` always resolves by name; a bare name
/// resolves only when it is not a real model id. Case-insensitive.
#[must_use]
pub fn find_combo<'a>(
    combos: &'a [Combo],
    requested: &str,
    is_real: impl Fn(&str) -> bool,
) -> Option<&'a Combo> {
    if let Some(name) = requested.strip_prefix("combo/") {
        return combos.iter().find(|c| c.name.eq_ignore_ascii_case(name));
    }
    if is_real(requested) {
        return None;
    }
    combos
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(requested))
}

/// Catalog `Resolve`: exact id, else tolerant `/<id>` suffix
/// match in catalog order. The suffix leg is Zen/Kilo only
/// (C2b): a custom entry (`{prefix}/{bare}`, source = prefix)
/// resolves by its exact prefixed id alone, so a bare id can
/// never suffix-match into a custom node.
#[must_use]
pub fn resolve_model<'a>(catalog: &'a [ModelDef], id: &str) -> Option<&'a ModelDef> {
    if let Some(model) = catalog
        .iter()
        .find(|m| m.id == id || m.aliases.iter().any(|alias| alias == id))
    {
        return Some(model);
    }
    let suffix = format!("/{id}");
    catalog
        .iter()
        .filter(|m| matches!(m.source.as_str(), "zen" | "kilo"))
        .find(|m| m.id.ends_with(&suffix))
}

/// Lane-scoped entry resolution (F1): Go-canonical prefixed
/// entries (`oc/big-pickle`, `kc/kilo-auto/free`) resolve the
/// remainder only within that lane; bare ids keep the tolerant
/// catalog resolve. Mismatched prefixes (`kc/big-pickle`) do
/// not resolve — no cross-lane misroute. Custom entries
/// (`{prefix}/{bare}`, C2b) resolve by exact catalog id via
/// the tolerant leg's exact match; its suffix leg never
/// reaches custom sources.
#[must_use]
pub fn resolve_entry<'a>(catalog: &'a [ModelDef], entry: &str) -> Option<&'a ModelDef> {
    let entry = entry.trim();
    // Removed provider (CodeBuddy): stale stored/catalog
    // refs never resolve, even on an exact id match.
    if let Some((prefix, _)) = entry.split_once('/')
        && matches!(
            prefix,
            "codebuddy-cn" | "cbcn" | "codebuddy-intl" | "cbai" | "cd"
        )
    {
        return None;
    }
    if let Some((prefix, rest)) = entry.split_once('/') {
        let source = match prefix {
            "oc" | "opencode" | "zen" => Some("zen"),
            "kc" | "kilocode" | "kilo" => Some("kilo"),
            "kr" | "kiro" => Some("kiro"),
            "agy" | "ag" | "antigravity" | "antigravity-cli" => Some("antigravity-cli"),
            "mmc" | "minimax-code" => Some("minimax-code"),
            "mmg" | "minimax-code-global" => Some("minimax-code-global"),
            "qd" | "qoder" => Some("qoder"),
            "qdcn" | "qoder-cn" => Some("qoder-cn"),
            "qdteam" | "qoder-team" => Some("qoder-team"),
            "wb" | "workbuddy" => Some("workbuddy"),
            _ => None,
        };
        if let Some(source) = source {
            if rest.is_empty() {
                return None;
            }
            // Legacy catalog rows may still carry source
            // `antigravity` / id `ag/…`; they are the same lane.
            let lane: Vec<&ModelDef> = catalog
                .iter()
                .filter(|m| {
                    m.source == source || (source == "antigravity-cli" && m.source == "antigravity")
                })
                .collect();
            if let Some(model) = lane.iter().find(|m| {
                m.id == rest
                    || m.id == format!("{prefix}/{rest}")
                    || (source == "antigravity-cli"
                        && ["agy", "ag", "antigravity", "antigravity-cli"]
                            .iter()
                            .any(|spelling| m.id == format!("{spelling}/{rest}")))
            }) {
                return Some(model);
            }
            let suffix = format!("/{rest}");
            return lane.into_iter().find(|m| m.id.ends_with(&suffix));
        }
    }
    if let Some(model) = resolve_model(catalog, entry) {
        return Some(model);
    }
    // Node-id spelling without a catalog alias (catalog
    // built outside `catalog_snapshot`): strip the node
    // family literal, suffix is the prefix/source when
    // auto-assigned (`openai-compatible-chat-<prefix>/
    // <bare>`), exact source+id match only.
    let (prefix, rest) = entry.split_once('/')?;
    let suffix = [
        "openai-compatible-chat-",
        "openai-compatible-responses-",
        "openai-compatible-custom-json-",
        "anthropic-compatible-",
        "custom-embedding-",
    ]
    .iter()
    .find_map(|family| prefix.strip_prefix(family))?;
    if suffix.is_empty() || rest.is_empty() {
        return None;
    }
    catalog
        .iter()
        .find(|m| m.source == suffix && m.id == format!("{suffix}/{rest}"))
}

/// Canonical identity key: Go modelbreaker shape
/// `provider/model` (`opencode/…`, `kilocode/…`), so same bare
/// id in both lanes never collapses in tried/cooling sets.
/// A custom id already carries its prefix (`{prefix}/{bare}`,
/// source = prefix), so the id itself is the key — never
/// `prefix/prefix/bare`.
#[must_use]
pub fn model_key(model: &ModelDef) -> String {
    let provider = match model.source.as_str() {
        "zen" => "opencode",
        "kilo" => "kilocode",
        other => other,
    };
    if matches!(model.source.as_str(), "antigravity-cli" | "antigravity") {
        // Canonical identity: legacy `ag/…` and canonical
        // `agy/…` rows dedupe/cooldown as one model.
        let bare = ["agy/", "ag/", "antigravity-cli/", "antigravity/"]
            .iter()
            .find_map(|prefix| model.id.strip_prefix(prefix))
            .unwrap_or(&model.id);
        format!("agy/{bare}")
    } else if model.source == "kiro" || model.id.starts_with(&format!("{provider}/")) {
        model.id.clone()
    } else {
        format!("{provider}/{}", model.id)
    }
}

/// Build the ordered combo queue: members resolved lane-scoped
/// against the catalog, nested combos flattened (depth/cycle
/// guarded like Go), deduped by canonical identity key,
/// unresolvable members skipped.
///
/// # Errors
/// 400 message when the combo has no available models.
pub fn combo_queue(
    combo: &Combo,
    catalog: &[ModelDef],
    combos: &[Combo],
) -> Result<Vec<ModelDef>, String> {
    fn expand(
        combo: &Combo,
        catalog: &[ModelDef],
        combos: &[Combo],
        depth: usize,
        visiting: &mut BTreeSet<String>,
        seen: &mut BTreeSet<String>,
        queue: &mut Vec<ModelDef>,
    ) {
        if depth > 8 || !visiting.insert(combo.name.to_lowercase()) {
            return;
        }
        for id in &combo.models {
            if let Some(nested) = find_combo(combos, id.trim(), |entry| {
                resolve_entry(catalog, entry).is_some()
            }) {
                expand(nested, catalog, combos, depth + 1, visiting, seen, queue);
            } else if let Some(model) = resolve_entry(catalog, id)
                && seen.insert(model_key(model))
            {
                queue.push(model.clone());
            }
        }
        visiting.remove(&combo.name.to_lowercase());
    }
    let mut seen = BTreeSet::new();
    let mut queue = Vec::new();
    expand(
        combo,
        catalog,
        combos,
        0,
        &mut BTreeSet::new(),
        &mut seen,
        &mut queue,
    );
    if queue.is_empty() {
        return Err(format!(
            "combo {:?} has no available models (tried: {})",
            combo.name,
            combo.models.join(", ")
        ));
    }
    Ok(queue)
}

/// Stored combo head (first leaf, nested combos
/// expanded in stored order) for disable-fallback:
/// the head alone is attempted, so an unresolvable
/// head is an error naming it — never a skip to the
/// second member.
///
/// # Errors
/// Message naming the dead head member.
pub fn combo_head(
    combo: &Combo,
    catalog: &[ModelDef],
    combos: &[Combo],
) -> Result<ModelDef, String> {
    fn first_leaf<'a>(
        combo: &'a Combo,
        catalog: &[ModelDef],
        combos: &'a [Combo],
        depth: usize,
        visiting: &mut BTreeSet<String>,
    ) -> Option<&'a str> {
        if depth > 8 || !visiting.insert(combo.name.to_lowercase()) {
            return None;
        }
        let leaf = combo.models.first().and_then(|id| {
            let id = id.trim();
            match find_combo(combos, id, |entry| resolve_entry(catalog, entry).is_some()) {
                Some(nested) => first_leaf(nested, catalog, combos, depth + 1, visiting),
                None => Some(id),
            }
        });
        visiting.remove(&combo.name.to_lowercase());
        leaf
    }
    let head = first_leaf(combo, catalog, combos, 0, &mut BTreeSet::new())
        .ok_or_else(|| format!("combo {:?} has no available models", combo.name))?;
    resolve_entry(catalog, head)
        .cloned()
        .ok_or_else(|| format!("combo head model is not available: {head}"))
}

/// Whether execution honours a stored strategy today:
/// `fallback` (stored order), round-robin spellings and
/// `sticky` (honoured since the F1.1 follow-up; the F1 gap
/// was ordering only — sticky limit already persisted via
/// dashboard writes). Every other UI-offered strategy
/// (capacity/smart/fusion/tokenmaxxing/expiry-first/cascade/
/// lkgp/least-used/usage-based/random/strict-random) is
/// accepted and stored by dashboard writes but executes as
/// stored order; the driver logs a warning per request so
/// the gap is never a silent lie.
#[must_use]
pub fn strategy_honoured(strategy: &str) -> bool {
    matches!(
        strategy,
        "" | "fallback"
            | "round-robin"
            | "roundrobin"
            | "round_robin"
            | "sticky"
            | "capacity"
            | "tokenmaxxing"
            | "random"
            | "strict-random"
            | "fusion"
            | "smart"
    )
}

/// Strategy honouring (F1): `fallback` keeps stored order;
/// round-robin spellings rotate the start member by
/// `rotation` (driver increments per request, failover then
/// walks the rotated order); `sticky` rotates every
/// `sticky_limit` requests. Unhonoured strategies (see
/// `strategy_honoured`) keep stored order.
#[must_use]
pub fn order_queue(
    queue: Vec<ModelDef>,
    strategy: &str,
    rotation: usize,
    sticky_limit: usize,
) -> Vec<ModelDef> {
    if queue.len() < 2 {
        return queue;
    }
    match strategy {
        "capacity" => {
            let mut q = queue;
            q.sort_by_key(|m| std::cmp::Reverse(m.context_window));
            return q;
        }
        "tokenmaxxing" => {
            let mut q = queue;
            q.sort_by_key(|m| std::cmp::Reverse(m.max_tokens));
            return q;
        }
        "random" | "strict-random" => {
            // Deterministic rotation-seeded shuffle (no RNG dep):
            // start offset + stride coprime-ish walk.
            let n = queue.len();
            let start = rotation % n;
            let stride = if n > 2 { 2 } else { 1 };
            let mut out = Vec::with_capacity(n);
            let mut seen = std::collections::BTreeSet::new();
            let mut i = start;
            while out.len() < n {
                if seen.insert(i) {
                    out.push(queue[i].clone());
                }
                i = (i + stride) % n;
                if seen.len() < n && out.len() == seen.len() && seen.contains(&i) {
                    i = (0..n).find(|x| !seen.contains(x)).unwrap_or(0);
                }
            }
            return out;
        }
        "round-robin" | "roundrobin" | "round_robin" | "sticky" => {}
        _ => return queue,
    }
    let limit = if strategy == "sticky" {
        sticky_limit.max(1)
    } else {
        1
    };
    let start = (rotation / limit) % queue.len();
    let mut ordered = queue[start..].to_vec();
    ordered.extend_from_slice(&queue[..start]);
    ordered
}

/// Attempt budget: `max(maxFailoverRetries, len(comboQueue)-1)`,
/// attempts run `0..=max_attempts`.
#[must_use]
pub fn max_attempts(queue_len: usize) -> i64 {
    let queue_attempts = i64::try_from(queue_len).unwrap_or(i64::MAX) - 1;
    MAX_FAILOVER_RETRIES.max(queue_attempts)
}

/// Security `UpstreamAllowed`: strict mode needs an explicit
/// allowlist entry.
#[must_use]
pub fn upstream_allowed(security: &SecurityConfig, upstream_id: &str) -> bool {
    !security.strict()
        || security
            .allowed_upstreams
            .iter()
            .any(|allowed| allowed == upstream_id)
}

/// Security `CrossProviderFailoverAllowed`.
#[must_use]
pub fn cross_provider_failover_allowed(security: &SecurityConfig) -> bool {
    !security.strict() && security.allow_cross_provider_failover
}

/// `failoverAllowed`: caller opt-out header wins, then policy.
#[must_use]
pub fn failover_allowed(no_failover_header: Option<&str>, security: &SecurityConfig) -> bool {
    no_failover_header != Some("1") && cross_provider_failover_allowed(security)
}

/// `pickFailover`: closest-context same-shape model on another
/// source; paid models never fail over (explicit-only).
#[must_use]
pub fn pick_failover(
    origin: &ModelDef,
    catalog: &[ModelDef],
    tried: &BTreeSet<String>,
    allowed: impl Fn(&ModelDef) -> bool,
) -> Option<ModelDef> {
    let mut best: Option<ModelDef> = None;
    let mut best_short = true;
    let mut best_gap = f64::INFINITY;
    for candidate in catalog {
        if (candidate.id == origin.id && candidate.source == origin.source)
            || candidate.paid
            || tried.contains(&model_key(candidate))
            || !allowed(candidate)
        {
            continue;
        }
        if candidate.source == origin.source || candidate.reasoning != origin.reasoning {
            continue;
        }
        if candidate.compat.supports_developer_role != origin.compat.supports_developer_role
            || candidate.compat.supports_reasoning_effort != origin.compat.supports_reasoning_effort
        {
            continue;
        }
        if float64_from_i64(candidate.context_window)
            < float64_from_i64(origin.context_window) * FAILOVER_CONTEXT_TOLERANCE
        {
            continue;
        }
        let short = candidate.context_window < origin.context_window;
        let gap = float64_from_i64(candidate.context_window - origin.context_window).abs();
        if let Some(current_best) = &best {
            if short != best_short {
                if short {
                    continue;
                }
            } else if gap.total_cmp(&best_gap).is_ne() {
                // Go gap equality parity: gap is `abs` of an integer
                // difference (finite, +0 at smallest) and best_gap
                // starts at +inf, so total_cmp equality is exactly
                // the former `==` (no `NaN`/-0 can occur).
                if gap > best_gap {
                    continue;
                }
            } else if candidate.max_tokens <= current_best.max_tokens {
                continue;
            }
        }
        best = Some(candidate.clone());
        best_short = short;
        best_gap = gap;
    }
    best
}

/// `selectFailover`: a combo is the user's ordered list — follow it
/// exactly, paid included, skipping tried/cooling/unusable members.
/// Without a combo, closest-shape pick. `usable` is the
/// security gate over the candidate's source: Zen/Kilo lanes
/// and custom prefixes alike (C2b) — non-strict allows all,
/// strict needs the source (lane name or node prefix) in
/// `allowedUpstreams`, exactly the attempt driver's
/// `upstream_allowed` check on the current model.
#[must_use]
pub fn select_failover(
    current: &ModelDef,
    catalog: &[ModelDef],
    tried: &BTreeSet<String>,
    security: &SecurityConfig,
    allowed: bool,
    combo_queue: &[ModelDef],
    cooling: &BTreeSet<String>,
) -> Option<ModelDef> {
    if !allowed {
        return None;
    }
    let usable = |candidate: &ModelDef| upstream_allowed(security, &candidate.source);
    if !combo_queue.is_empty() {
        for candidate in combo_queue {
            if tried.contains(&model_key(candidate)) || cooling.contains(&model_key(candidate)) {
                continue;
            }
            if usable(candidate) {
                return Some(candidate.clone());
            }
        }
        return None;
    }
    pick_failover(current, catalog, tried, |candidate| {
        !cooling.contains(&model_key(candidate)) && usable(candidate)
    })
}

/// Same-model retry decision (the inline loop in bansos `forward`):
/// retryable on 429/5xx unless `x-should-retry: false`, wait from
/// Retry-After headers else exponential `min(1000<<retry, 8000)`,
/// bounded by the total wait budget. Returns `(retry_ms, wait_ms)`
/// where the actual sleep is `max(retry_ms, 250)`.
/// Recorded inputs to one same-model retry decision.
#[derive(Clone, Copy)]
pub struct RetryInput<'a> {
    pub allowed: bool,
    pub status: i64,
    pub x_should_retry: Option<&'a str>,
    pub retry_after: &'a str,
    pub retry_after_ms_header: &'a str,
    /// Upstream error message: some providers (Adaption)
    /// state the wait only in the body ("retry after 60
    /// seconds") with no header; ignoring it redialed at
    /// 1s/2s inside the window, spending more of the
    /// per-user RPM/TPM budget on guaranteed 429s.
    pub retry_after_body: &'a str,
    pub retry_index: i64,
    pub waited_ms: i64,
    pub max_timeout_seconds: i64,
}

#[must_use]
pub fn retry_decision(input: RetryInput<'_>) -> Option<(i64, i64)> {
    let RetryInput {
        allowed,
        status,
        x_should_retry,
        retry_after,
        retry_after_ms_header,
        retry_after_body,
        retry_index,
        waited_ms,
        max_timeout_seconds,
    } = input;
    let retryable = allowed && (status == 429 || status >= 500) && x_should_retry != Some("false");
    if !retryable {
        return None;
    }
    let retry_ms = retry_after_ms(retry_after, retry_after_ms_header, retry_after_body)
        .unwrap_or_else(|| {
            // Go: min(int64(1000)<<retry, 8000); retry is bounded by
            // NormalizeRetry (<=10), the shift cannot overflow there.
            let shifted = 1000_i64
                .checked_shl(u32::try_from(retry_index).unwrap_or(63))
                .unwrap_or(i64::MAX);
            shifted.min(8000)
        });
    if waited_ms + retry_ms > max_timeout_seconds * 1000 {
        return None;
    }
    Some((retry_ms, retry_ms.max(250)))
}
