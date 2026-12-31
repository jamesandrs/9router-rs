use std::net::IpAddr;

use serde_json::{Value, json};

use super::KeyPolicy;
use super::secret::{constant_time_eq, mask_secret, rfc3339_utc};
use super::store::KeyStore;

// ---------- 1a-ii enforcement ----------

/// Go `RequireApiKey` messages, verbatim, except expiry:
/// unknown, rotated, revoked, deleted and expired secrets
/// are indistinguishable ("Invalid API key.", no oracle);
/// only a known-but-inactive row says more, as Go does.
pub const MSG_MISSING: &str = concat!(
    "Authentication required. Provide an API key via ",
    "Authorization: Bearer <key> header or ?key=<key> ",
    "query parameter."
);
pub const MSG_INVALID: &str = "Invalid API key.";
pub const MSG_INACTIVE: &str = "Invalid or inactive API key.";
/// Expired answers the identical shape/message as unknown
/// (no expiry oracle; divergence from Go's distinct text).
pub const MSG_EXPIRED: &str = MSG_INVALID;
pub const MSG_STORE_DOWN: &str =
    "keys store unavailable; authentication is fail-closed until it is repaired";
pub const MSG_BACKOFF: &str = "Too many failed authentication attempts. Retry later.";

/// Failed-auth backoff bounds (new hardening; Go has none):
/// 10 failures from one IP inside a sliding 60s window and
/// further *failed* attempts from that IP answer 429 +
/// `Retry-After` until the oldest failure leaves the window.
/// A correct key from the same IP always works and clears the
/// window, so this cannot lock a legitimate holder out (no
/// lockout `DoS`). Memory is bounded: at most 1024 IPs tracked
/// (expired windows pruned first, then oldest-seen evicted)
/// and at most 64 failure stamps kept per IP.
pub const BACKOFF_THRESHOLD: usize = 10;
pub const BACKOFF_WINDOW_MS: i64 = 60_000;
pub const BACKOFF_MAX_IPS: usize = 1024;
/// Go `apiKeyUsageFlushInterval`.
const USAGE_FLUSH_MS: i64 = 5_000;

/// The authenticated key's identity snapshot for activity
/// attribution (id + name/display at serve time, so deleted
/// keys keep a labeled history bucket).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthIdentity {
    pub id: String,
    pub name: String,
    pub display: String,
    pub governance: KeyPolicy,
}

/// One enforcement verdict. `Off` = zero stored keys (auth
/// off, presented secret ignored, local-no-key bucket).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthVerdict {
    Off,
    Allowed(Box<AuthIdentity>),
    Missing,
    Invalid,
    Inactive,
    Expired,
    /// Keys DB unreadable/corrupt mid-flight: fail closed.
    StoreDown,
}

impl AuthVerdict {
    /// Go message for a refusal verdict (`None` when allowed).
    #[must_use]
    pub fn refusal_message(&self) -> Option<&'static str> {
        match self {
            Self::Off | Self::Allowed(_) => None,
            Self::Missing => Some(MSG_MISSING),
            Self::Invalid => Some(MSG_INVALID),
            Self::Inactive => Some(MSG_INACTIVE),
            Self::Expired => Some(MSG_EXPIRED),
            Self::StoreDown => Some(MSG_STORE_DOWN),
        }
    }
}

/// Go `ExtractApiKey`, with the stream rule adapted to this
/// router's routes: Go accepts `?key=`/`?apiKey=` only when
/// the path ends in `/stream`, but no enforced Rust lane has
/// such a path (streaming here is the body's `stream: true`),
/// so the caller passes `stream_request` for a streaming
/// chat/messages/responses turn and query keys are accepted
/// only then. Non-stream query keys are ignored (missing),
/// exactly as Go ignores them off `/stream`. `x-goog-api-key`
/// is not a client-key header in Go and is rejected here too
/// (JS-only surface; ledgered divergence from JS, parity with
/// Go). Header precedence and the empty-Bearer no-fallthrough
/// are Go's.
#[must_use]
pub fn extract_presented(
    authorization: Option<&str>,
    x_api_key: Option<&str>,
    query: Option<&str>,
    stream_request: bool,
) -> Option<String> {
    if let Some(auth) = authorization.filter(|v| !v.is_empty())
        && let Some((scheme, token)) = auth.split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        let token = token.trim();
        // Go returns the empty string here without falling
        // through to X-API-Key.
        return (!token.is_empty()).then(|| token.to_string());
    }
    if let Some(key) = x_api_key.filter(|v| !v.is_empty()) {
        return Some(key.to_string());
    }
    if stream_request {
        for name in ["key", "apiKey"] {
            if let Some(value) = query_param(query, name).filter(|v| !v.is_empty()) {
                return Some(value);
            }
        }
    }
    None
}

/// One query parameter, percent-decoded (`+` is literal in a
/// key, not a space: Go `url.Values` decodes `+` to space,
/// but a minted secret is `sk-` + hex and never carries
/// either; decoding `%XX` covers hand-built URLs).
fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == name {
            return Some(percent_decode(value));
        }
    }
    None
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(u8::try_from(hi * 16 + lo).unwrap_or(b'%'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// RFC3339 to epoch ms; `None` when unparseable (Go
/// `isApiKeyExpired` fails closed on a corrupt expiry).
pub(crate) fn rfc3339_ms(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<i64> { value.get(range)?.parse().ok() };
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &value[19..];
    let mut millis = 0_i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        millis = format!("{digits:0<3}").get(..3)?.parse().ok()?;
        rest = &frac[digits.len()..];
    }
    let offset_ms = if rest == "Z" || rest == "z" {
        0
    } else {
        let sign = rest.chars().next().filter(|c| *c == '+' || *c == '-')?;
        let parts: Vec<&str> = rest[1..].split(':').collect();
        if parts.len() != 2 {
            return None;
        }
        let oh: i64 = parts[0].parse().ok()?;
        let om: i64 = parts[1].parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        let total = (oh * 60 + om) * 60_000;
        if sign == '+' { total } else { -total }
    };
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis - offset_ms)
}

/// Expiry + allowlist verdicts for `authenticate`: expired
/// (Go: now.After(expires) — equal is still valid; an
/// unparseable expiry fails closed as expired) and corrupt
/// allowlist JSON fails closed (503), never "allow all".
fn check_expiry_allowlist(
    expires_at: &str,
    allowed_raw: &str,
    now_ms: i64,
) -> Result<Vec<String>, AuthVerdict> {
    if !expires_at.is_empty() {
        match rfc3339_ms(expires_at) {
            Some(expires_ms) if now_ms > expires_ms => return Err(AuthVerdict::Expired),
            Some(_) => {}
            None => return Err(AuthVerdict::Expired),
        }
    }
    match serde_json::from_str::<Vec<String>>(allowed_raw) {
        Ok(models) => Ok(models),
        Err(_) if allowed_raw.trim().is_empty() => Ok(Vec::new()),
        Err(_) => Err(AuthVerdict::StoreDown),
    }
}

/// One `apiKeys` row as authentication reads it.
struct AuthRow {
    id: String,
    stored: String,
    display: String,
    name: Option<String>,
    is_active: i64,
    expires_at: String,
    allowed_raw: String,
    rpm: i64,
    concurrency: i64,
    token_quota: i64,
    limit_micros: i64,
    limit_tokens: i64,
    budget_period: String,
    alert_pct: i64,
    hard_cutoff: i64,
    quota_reset_at_ms: i64,
    quota_reset_after_id: i64,
    tokens_per_minute: i64,
    requests_per_hour: i64,
    requests_per_day: i64,
    context_limit: i64,
    queue_timeout_ms: i64,
    temp_budget_increase_micros: i64,
    temp_budget_expiry: String,
    max_budget_per_session: i64,
    max_iterations: i64,
    require_session_id: i64,
    plan_id: String,
}

fn auth_row(conn: &rusqlite::Connection, hash: &str) -> Result<AuthRow, rusqlite::Error> {
    conn.query_row(
        "SELECT id, keyHash, keyDisplay, name, isActive, expiresAt, \
         allowedModels, rateLimitRpm, rateLimitConcurrency, \
         tokenQuota, limitMicros, limitTokens, budgetPeriod, \
         alertPct, hardCutoff, quotaResetAtMs, quotaResetAfterId, \
         rateLimitTpm, rateLimitRph, rateLimitRpd, contextLimit, queueTimeoutMs, \
         tempBudgetIncreaseMicros, tempBudgetExpiry, \
         maxBudgetPerSession, maxIterations, requireSessionID, planId \
         FROM apiKeys WHERE keyHash = ?1",
        [hash],
        |r| {
            Ok(AuthRow {
                id: r.get(0)?,
                stored: r.get(1)?,
                display: r.get(2)?,
                name: r.get(3)?,
                is_active: r.get(4)?,
                expires_at: r.get(5)?,
                allowed_raw: r.get(6)?,
                rpm: r.get(7)?,
                concurrency: r.get(8)?,
                token_quota: r.get(9)?,
                limit_micros: r.get(10)?,
                limit_tokens: r.get(11)?,
                budget_period: r.get(12)?,
                alert_pct: r.get(13)?,
                hard_cutoff: r.get(14)?,
                quota_reset_at_ms: r.get(15)?,
                quota_reset_after_id: r.get(16)?,
                tokens_per_minute: r.get(17)?,
                requests_per_hour: r.get(18)?,
                requests_per_day: r.get(19)?,
                context_limit: r.get(20)?,
                queue_timeout_ms: r.get(21)?,
                temp_budget_increase_micros: r.get(22)?,
                temp_budget_expiry: r.get(23)?,
                max_budget_per_session: r.get(24)?,
                max_iterations: r.get(25)?,
                require_session_id: r.get(26)?,
                plan_id: r.get(27)?,
            })
        },
    )
}

impl KeyStore {
    /// Resolve a dashboard-selected key id to its identity
    /// (eval runner attribution, Go playground parity): only
    /// an existing, active, unexpired row scopes a run.
    /// `Err(message)` is the dashboard 400 text.
    ///
    /// # Errors
    /// Unknown/inactive or expired key, Go messages.
    pub fn identity_by_id(&self, id: &str, now_ms: i64) -> Result<AuthIdentity, String> {
        let rows = self
            .rows()
            .map_err(|_| "unknown or inactive key".to_string())?;
        let row = rows
            .into_iter()
            .find(|r| r.id == id && r.is_active == 1)
            .ok_or_else(|| "unknown or inactive key".to_string())?;
        if !row.expires_at.is_empty() {
            match rfc3339_ms(&row.expires_at) {
                Some(expires_ms) if now_ms < expires_ms => {}
                _ => return Err("expired API key".into()),
            }
        }
        // Fail closed on a dangling/corrupt plan (eval
        // runs enforce this identity's governance).
        let governance = super::ops::resolve_row_checked(self, &row)?;
        Ok(AuthIdentity {
            id: row.id,
            name: row.name.unwrap_or_default(),
            display: row.key_display,
            governance,
        })
    }

    /// Enforcement verdict for one presented secret. Reads the
    /// DB every call; no cache. Stored count > 0 enforces
    /// (inactive rows included); zero stored = [`AuthVerdict::Off`]
    /// regardless of what was presented.
    pub fn authenticate(&mut self, presented: Option<&str>, now_ms: i64) -> AuthVerdict {
        match self.counts() {
            Ok((0, _)) => return AuthVerdict::Off,
            Ok(_) => {}
            Err(_) => return AuthVerdict::StoreDown,
        }
        let Some(secret) = presented.filter(|s| !s.is_empty()) else {
            return AuthVerdict::Missing;
        };
        let hash = router_core::sha256::hex_digest(secret.as_bytes());
        let row = match auth_row(&self.conn, &hash) {
            Ok(row) => row,
            Err(rusqlite::Error::QueryReturnedNoRows) => return AuthVerdict::Invalid,
            Err(_) => return AuthVerdict::StoreDown,
        };
        let AuthRow {
            id,
            stored,
            display,
            name,
            is_active,
            expires_at,
            allowed_raw,
            rpm,
            concurrency,
            token_quota,
            limit_micros,
            limit_tokens,
            budget_period,
            alert_pct,
            hard_cutoff,
            quota_reset_at_ms,
            quota_reset_after_id,
            tokens_per_minute,
            requests_per_hour,
            requests_per_day,
            context_limit,
            queue_timeout_ms,
            temp_budget_increase_micros,
            temp_budget_expiry,
            max_budget_per_session,
            max_iterations,
            require_session_id,
            plan_id,
        } = row;
        if !constant_time_eq(stored.as_bytes(), hash.as_bytes()) {
            return AuthVerdict::Invalid;
        }
        if is_active != 1 {
            return AuthVerdict::Inactive;
        }
        let allowed_models = match check_expiry_allowlist(&expires_at, &allowed_raw, now_ms) {
            Ok(models) => models,
            Err(verdict) => return verdict,
        };
        // V6: plan under key; a named plan that cannot be
        // read fails closed (delete nulls keys, so a
        // dangling id is corruption, not a normal state).
        let plan = if plan_id.is_empty() {
            None
        } else {
            match self.plan(&plan_id) {
                Ok(Some(plan)) => Some(plan),
                _ => return AuthVerdict::StoreDown,
            }
        };
        self.record_usage(&id, now_ms);
        let stored = KeyPolicy {
            allowed_models,
            rate_limit_rpm: rpm,
            rate_limit_tpm: tokens_per_minute,
            rate_limit_rph: requests_per_hour,
            rate_limit_rpd: requests_per_day,
            rate_limit_concurrency: concurrency,
            context_limit,
            queue_timeout_ms,
            temp_budget_increase_micros,
            temp_budget_expiry,
            max_budget_per_session,
            max_iterations,
            require_session_id: require_session_id != 0,
            token_quota,
            limit_micros,
            limit_tokens,
            budget_period,
            alert_pct,
            hard_cutoff: hard_cutoff != 0,
            quota_reset_at_ms,
            quota_reset_after_id,
            plan_id,
            global_concurrency_only: false,
        };
        AuthVerdict::Allowed(Box::new(AuthIdentity {
            id,
            name: name.unwrap_or_default(),
            display,
            governance: stored.resolved_with_plan(plan.as_ref()),
        }))
    }

    /// Go `RecordApiKeyUsage`: accumulate in memory, flush one
    /// delta UPDATE at most once per 5s per key, never through
    /// the credential backup. Best-effort: a failed flush only
    /// undercounts, it never fails the served request.
    fn record_usage(&mut self, id: &str, now_ms: i64) {
        let entry = self
            .pending_usage
            .entry(id.to_string())
            .or_insert_with(|| (0, String::new(), now_ms));
        entry.0 += 1;
        entry.1 = rfc3339_utc(now_ms);
        if now_ms - entry.2 >= USAGE_FLUSH_MS {
            let (count, last_used, _) = entry.clone();
            entry.0 = 0;
            entry.2 = now_ms;
            self.flush_usage_delta(id, count, &last_used);
        }
    }

    fn flush_usage_delta(&self, id: &str, count: i64, last_used: &str) {
        if count == 0 {
            return;
        }
        if let Err(error) = self.conn.execute(
            "UPDATE apiKeys SET usedCount = usedCount + ?1, lastUsedAt = ?2 WHERE id = ?3",
            rusqlite::params![count, last_used, id],
        ) {
            // Counts only; never the secret (id is not secret).
            tracing::warn!(%error, "api key usage flush failed");
        }
    }

    /// Persist every pending usage delta now (dashboard reads
    /// and row mutations; direct UPDATE, no backup).
    pub fn flush_pending_usage(&mut self) {
        let pending: Vec<(String, i64, String)> = self
            .pending_usage
            .iter_mut()
            .filter(|(_, (count, _, _))| *count > 0)
            .map(|(id, (count, last_used, _))| {
                let taken = *count;
                *count = 0;
                (id.clone(), taken, last_used.clone())
            })
            .collect();
        for (id, count, last_used) in pending {
            self.flush_usage_delta(&id, count, &last_used);
        }
    }

    /// Live key labels for the usage-by-key view:
    /// `(id, name, display, active)`. Counts/labels only.
    pub fn live_labels(&self) -> Vec<(String, String, String, bool)> {
        self.rows().map_or_else(
            |_| Vec::new(),
            |rows| {
                rows.into_iter()
                    .map(|row| {
                        (
                            row.id,
                            row.name.unwrap_or_default(),
                            row.key_display,
                            row.is_active == 1,
                        )
                    })
                    .collect()
            },
        )
    }
}

/// Per-IP failed-auth backoff (bounds on
/// [`BACKOFF_THRESHOLD`]). Pure over injected time.
#[derive(Debug, Default)]
pub struct AuthBackoff {
    /// ip -> failure timestamps (ms) inside the window,
    /// oldest first.
    failures: std::collections::HashMap<IpAddr, std::collections::VecDeque<i64>>,
}

impl AuthBackoff {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one failed attempt; `Some(retry_after_secs)`
    /// when this failure crosses the threshold and the answer
    /// should be 429 instead of 401. The first
    /// [`BACKOFF_THRESHOLD`] failures in the window still
    /// answer 401; the next failed attempt is the first 429.
    pub fn record_failure(&mut self, ip: IpAddr, now_ms: i64) -> Option<u64> {
        self.prune(now_ms);
        if !self.failures.contains_key(&ip) && self.failures.len() >= BACKOFF_MAX_IPS {
            // Evict the entry whose newest failure is oldest.
            if let Some(victim) = self
                .failures
                .iter()
                .min_by_key(|(_, stamps)| stamps.back().copied().unwrap_or(i64::MIN))
                .map(|(ip, _)| *ip)
            {
                self.failures.remove(&victim);
            }
        }
        let stamps = self.failures.entry(ip).or_default();
        let over = stamps.len() >= BACKOFF_THRESHOLD;
        let retry = stamps.front().map_or(1, |oldest| {
            let wait_ms = oldest + BACKOFF_WINDOW_MS - now_ms;
            u64::try_from((wait_ms + 999) / 1000).unwrap_or(1).max(1)
        });
        stamps.push_back(now_ms);
        // Per-IP queue cap (login-backoff parity): a
        // flooding IP cannot grow its stamp queue without
        // bound inside the window.
        while stamps.len() > 64 {
            stamps.pop_front();
        }
        over.then_some(retry)
    }

    /// A correct key clears the IP's window (no lockout `DoS`).
    pub fn record_success(&mut self, ip: IpAddr) {
        self.failures.remove(&ip);
    }

    fn prune(&mut self, now_ms: i64) {
        self.failures.retain(|_, stamps| {
            while stamps
                .front()
                .is_some_and(|oldest| now_ms - oldest >= BACKOFF_WINDOW_MS)
            {
                stamps.pop_front();
            }
            !stamps.is_empty()
        });
    }

    /// Tracked IPs (memory-bound fixture).
    #[must_use]
    pub fn tracked(&self) -> usize {
        self.failures.len()
    }
}

/// Recorded-core entry for the rust-anything diff: one
/// enforcement decision over a seeded store, Go middleware
/// envelope out. Input JSON: `{seed:[{id,secret,name,
/// isActive,expiresAt}], authorization, xApiKey, query,
/// stream, nowMs}`. Divergences vs Go are corpus-visible:
/// zero seed answers auth-off 200 (Go middleware alone 401s;
/// the stored-count gate is Jayden's criteria) and a
/// `stream:true` query key is accepted (Go wants a `/stream`
/// path suffix no Rust lane has).
#[doc(hidden)]
pub fn auth_record(input: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(input) else {
        return "{\"status\":0}".to_string();
    };
    let dir = std::env::temp_dir().join(format!(
        "9router-auth-record-{}-{}",
        std::process::id(),
        value
            .get("nowMs")
            .and_then(Value::as_i64)
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = (|| -> Option<String> {
        std::fs::create_dir_all(&dir).ok()?;
        let mut store = KeyStore::open(&dir).ok()?;
        for row in value.get("seed")?.as_array()? {
            let secret = row.get("secret")?.as_str()?;
            store
                .conn
                .execute(
                    "INSERT INTO apiKeys (id, keyHash, keyDisplay, name, isActive, \
                     createdAt, expiresAt) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        row.get("id")?.as_str()?,
                        router_core::sha256::hex_digest(secret.as_bytes()),
                        mask_secret(secret),
                        row.get("name").and_then(Value::as_str),
                        row.get("isActive").and_then(Value::as_i64).unwrap_or(1),
                        "2026-12-01T00:00:00Z",
                        row.get("expiresAt").and_then(Value::as_str).unwrap_or(""),
                    ],
                )
                .ok()?;
        }
        let presented = extract_presented(
            value.get("authorization").and_then(Value::as_str),
            value.get("xApiKey").and_then(Value::as_str),
            value.get("query").and_then(Value::as_str),
            value
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        );
        let now_ms = value.get("nowMs").and_then(Value::as_i64).unwrap_or(0);
        let verdict = store.authenticate(presented.as_deref(), now_ms);
        // Canonical alphabetical key order (the Go wrapper
        // marshals deterministically; the recording compares
        // the returned string).
        let body = match &verdict {
            AuthVerdict::Off => json!({"body": {"auth": "off", "ok": true}, "status": 200}),
            AuthVerdict::Allowed(identity) => {
                json!({"body": {"id": identity.id, "ok": true}, "status": 200})
            }
            refusal => {
                let status = if *refusal == AuthVerdict::StoreDown {
                    503
                } else {
                    401
                };
                json!({"body": {"error": {
                    "code": if status == 503 { "service_unavailable" } else { "invalid_api_key" },
                    "message": refusal.refusal_message().unwrap_or_default(),
                    "type": if status == 503 { "api_error" } else { "authentication_error" },
                }}, "status": status})
            }
        };
        Some(body.to_string())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    outcome.unwrap_or_else(|| "{\"status\":0}".to_string())
}
