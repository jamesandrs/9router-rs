use std::collections::BTreeMap;

use super::ids::{
    header_get, lower_header_clone, open_code_ua, zen_rotation_disabled, zen_ua_for_variant,
};
use super::model::Identity;
use super::store::{Rotated, ZenIdentityStore};

const PASSTHROUGH_HEADERS: [&str; 9] = [
    "user-agent",
    "x-opencode-client",
    "x-opencode-project",
    "x-opencode-session",
    "x-opencode-session-id",
    "x-opencode-parent-session-id",
    "x-session-affinity",
    "x-session-id",
    "x-parent-session-id",
];

impl ZenIdentityStore {
    /// Shape opencode headers for one attempt: passthrough identity,
    /// burned-session discard, UA precedence (env pin > rotated pool >
    /// caller > fallback), trace headers, optional request id.
    ///
    pub fn opencode_headers(
        &mut self,
        caller: Option<&BTreeMap<String, Vec<String>>>,
        with_request_header: bool,
        now: i64,
    ) -> BTreeMap<String, String> {
        let mut headers = passthrough_headers(caller);
        let identity = self.settle_identity(&mut headers, now);
        self.shape_headers(headers, &identity, with_request_header, now)
    }

    /// Load the current identity, discard a burned caller session,
    /// mint a rotated identity when the stored one is burned, and
    /// save a caller-supplied session/project as current. Order is
    /// the recorded pass: load, burned check, mint, discard/save.
    fn settle_identity(&mut self, headers: &mut BTreeMap<String, String>, now: i64) -> Identity {
        let mut identity = self.load(now);
        let caller_session = headers
            .get("x-opencode-session")
            .cloned()
            .unwrap_or_default();
        let caller_burned = self.is_burned(&caller_session, now);
        let identity_burned = self.is_burned(&identity.session, now);
        let burned = identity.session.clone();
        if identity_burned
            && (caller_burned || caller_session.is_empty())
            && !zen_rotation_disabled(&self.rotation_env)
        {
            identity = self.load(now);
            if self.is_burned(&identity.session, now) {
                identity = self.mint_rotated(&burned, now);
            }
        }
        if caller_burned {
            for name in [
                "x-opencode-session",
                "x-opencode-session-id",
                "x-opencode-parent-session-id",
                "x-session-affinity",
                "x-session-id",
                "x-parent-session-id",
                "x-opencode-project",
            ] {
                headers.remove(name);
            }
        }
        // Caller session rides this request's headers
        // only; saving it as the global identity clobbered
        // the rotated/epoch-bound identity (and its
        // variant/burned park) for every other conversation.
        identity
    }

    /// Final shaping: trace ids (minted in recorded order), session/
    /// project/parent resolution, UA precedence, affinity, optional
    /// request id.
    ///
    fn shape_headers(
        &mut self,
        mut headers: BTreeMap<String, String>,
        identity: &Identity,
        with_request_header: bool,
        now: i64,
    ) -> BTreeMap<String, String> {
        let trace_id = self.random_hex(16);
        let span_id = self.random_hex(8);
        let parent_span_id = self.random_hex(8);
        let session = headers
            .get("x-opencode-session")
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| identity.session.clone());
        let project = headers
            .get("x-opencode-project")
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| identity.project.clone());
        let parent = headers
            .get("x-opencode-parent-session-id")
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| identity.parent.clone());

        if !self.ua_env.trim().is_empty() {
            headers.insert("User-Agent".to_string(), open_code_ua(&self.ua_env));
        } else if self.ua_policy.trim().eq_ignore_ascii_case("full") {
            // Full-rotation policy: pool UA bound to the
            // TLS variant even on the initial attempt.
            headers.insert(
                "User-Agent".to_string(),
                zen_ua_for_variant(self.fingerprint_variant(), &self.ua_env),
            );
        } else if headers.contains_key("User-Agent") {
            // Caller opencode UA (passthrough-filtered)
            // rides verbatim even over a rotated identity:
            // downgrading a real client's UA to the pool
            // made the wire identity older than the caller.
        } else if identity.rotated {
            headers.insert(
                "User-Agent".to_string(),
                zen_ua_for_variant(self.fingerprint_variant(), &self.ua_env),
            );
        } else {
            headers.insert("User-Agent".to_string(), open_code_ua(&self.ua_env));
        }
        headers
            .entry("authorization".to_string())
            .or_insert_with(|| "Bearer public".to_string());
        headers
            .entry("x-opencode-client".to_string())
            .or_insert_with(|| "cli".to_string());
        headers.insert("x-opencode-project".to_string(), project);
        headers.insert("x-opencode-session".to_string(), session.clone());
        headers
            .entry("x-opencode-session-id".to_string())
            .or_insert_with(|| session.clone());
        if !parent.is_empty() {
            headers.insert("x-opencode-parent-session-id".to_string(), parent.clone());
        }
        // Upstream opencode @0c3831e model-request.ts:538-551:
        // affinity (root/parent session) rides x-session-affinity,
        // X-Session-Id and x-opencode-session; stable per conversation.
        // Conversation root: caller affinity stays stable
        // across quota-identity rotation (root split);
        // only a burned caller session discards it above.
        let affinity = headers
            .get("x-session-affinity")
            .filter(|v| !v.is_empty() && !self.is_burned(v, now))
            .cloned()
            .unwrap_or(if parent.is_empty() { session } else { parent });
        headers.insert("x-session-affinity".to_string(), affinity.clone());
        headers.insert("x-session-id".to_string(), affinity);
        headers
            .entry("b3".to_string())
            .or_insert_with(|| format!("{trace_id}-{span_id}-1-{parent_span_id}"));
        headers
            .entry("traceparent".to_string())
            .or_insert_with(|| format!("00-{trace_id}-{span_id}-01"));
        if with_request_header {
            let request = self.generate_request_id(now);
            headers.insert("x-opencode-request".to_string(), request);
        }
        headers
    }

    /// Replacement header set (lowercase keys) carrying
    /// `identity`, preserving non-identity entries of `prev`.
    fn headers_for(
        &mut self,
        prev: &BTreeMap<String, Vec<String>>,
        identity: &Identity,
        now: i64,
    ) -> BTreeMap<String, Vec<String>> {
        let ua = zen_ua_for_variant(self.fingerprint_variant(), &self.ua_env);
        let mut out = lower_header_clone(prev);
        for name in [
            "x-opencode-session",
            "x-opencode-session-id",
            "x-opencode-parent-session-id",
            "x-session-affinity",
            "x-session-id",
            "x-parent-session-id",
            "x-opencode-project",
            "user-agent",
            "b3",
            "traceparent",
            "x-opencode-request",
        ] {
            out.remove(name);
        }
        let trace_id = self.random_hex(16);
        let span_id = self.random_hex(8);
        let parent_span_id = self.random_hex(8);
        out.insert(
            "x-opencode-session-id".to_string(),
            vec![identity.session.clone()],
        );
        out.insert(
            "x-opencode-session".to_string(),
            vec![identity.session.clone()],
        );
        out.insert(
            "x-opencode-parent-session-id".to_string(),
            vec![identity.parent.clone()],
        );
        // Conversation root split: affinity from the
        // previous leg stays stable while the quota
        // session rotates beneath it (unless the root
        // itself is the burned session).
        let root = ["x-session-affinity", "x-session-id"]
            .iter()
            .map(|name| header_get(prev, name).to_string())
            .find(|value| !value.is_empty() && !self.is_burned(value, now))
            .unwrap_or_else(|| identity.parent.clone());
        out.insert("x-session-affinity".to_string(), vec![root.clone()]);
        // X-Session-Id carries affinity (root), not the rotated
        // session id (model-request.ts:548).
        out.insert("x-session-id".to_string(), vec![root]);
        out.insert(
            "x-opencode-project".to_string(),
            vec![identity.project.clone()],
        );
        out.insert("user-agent".to_string(), vec![ua]);
        out.insert(
            "b3".to_string(),
            vec![format!("{trace_id}-{span_id}-1-{parent_span_id}")],
        );
        out.insert(
            "traceparent".to_string(),
            vec![format!("00-{trace_id}-{span_id}-01")],
        );
        let request = self.generate_request_id(now);
        out.insert("x-opencode-request".to_string(), vec![request]);
        out.entry("x-opencode-client".to_string())
            .or_insert_with(|| vec!["cli".to_string()]);
        out.entry("authorization".to_string())
            .or_insert_with(|| vec!["Bearer <redacted>".to_string()]);
        out
    }

    /// Burn the current identity and mint a fresh one, returning the
    /// complete replacement header set (lowercase keys) plus the TLS
    /// variant. Disabled rotation returns a lowercase clone unchanged.
    ///
    /// # Errors
    /// The recorded Go panic text when the rotation count is negative
    /// enough to index the UA pool below zero.
    pub fn rotate(
        &mut self,
        prev: &BTreeMap<String, Vec<String>>,
        now: i64,
    ) -> Result<(BTreeMap<String, Vec<String>>, i64), String> {
        let (headers, variant, _) = self.rotate_cas(prev, self.generation, now)?;
        Ok((headers, variant))
    }

    /// CAS rotation for parallel legs executing outside the
    /// store lock: the leg snapshots `generation` with its
    /// headers; on a 429 it re-locks and rotates only when
    /// the generation is unchanged. A stale generation means
    /// another leg already rotated — adopt that newer
    /// identity's headers without minting, so no rotation or
    /// burned-session record is overwritten or lost, and
    /// identity churn stays bounded under a panel-wide 429.
    /// Returns (headers, TLS variant, generation now current).
    ///
    /// # Errors
    /// Same UA-pool error as [`Self::rotate`].
    pub fn rotate_cas(
        &mut self,
        prev: &BTreeMap<String, Vec<String>>,
        expected_generation: u64,
        now: i64,
    ) -> Result<Rotated, String> {
        if zen_rotation_disabled(&self.rotation_env) {
            return Ok((
                lower_header_clone(prev),
                self.fingerprint_variant(),
                self.generation,
            ));
        }
        if expected_generation != self.generation {
            let identity = self.load(now);
            let variant = self.fingerprint_variant();
            let headers = self.headers_for(prev, &identity, now);
            return Ok((headers, variant, self.generation));
        }
        let current = self.load(now);
        let burned = current.session.clone();
        self.mark_burned(&burned, now);
        let identity = self.mint_rotated(&burned, now);
        let variant = self.next_variant();
        let headers = self.headers_for(prev, &identity, now);
        Ok((headers, variant, self.generation))
    }

    /// Mint a fresh identity for a NEW warp egress epoch
    /// (reactive 429 hop / connect-failure hop): the
    /// previous hop's session (from `prev` headers, so a
    /// caller-supplied session is burned too) is discarded
    /// and session/project/parent all change — egress
    /// change alone does not reset Zen's session-keyed
    /// limit. Unlike [`Self::rotate_cas`] this always
    /// mints (bounded by the caller's hop budget), so no
    /// two hops of one request ever share an identity,
    /// even when a parallel leg rotated meanwhile.
    /// Disabled rotation returns a lowercase clone.
    ///
    /// # Errors
    /// Same UA-pool error as [`Self::rotate`].
    pub fn rotate_for_egress(
        &mut self,
        prev: &BTreeMap<String, Vec<String>>,
        epoch: u64,
        now: i64,
    ) -> Result<Rotated, String> {
        if zen_rotation_disabled(&self.rotation_env) {
            return Ok((
                lower_header_clone(prev),
                self.fingerprint_variant(),
                self.generation,
            ));
        }
        self.egress_epoch = Some(epoch);
        let burned = header_get(prev, "x-opencode-session").to_string();
        let burned = if burned.is_empty() {
            self.load(now).session
        } else {
            burned
        };
        self.mark_burned(&burned, now);
        let identity = self.mint_rotated(&burned, now);
        let variant = self.next_variant();
        let headers = self.headers_for(prev, &identity, now);
        Ok((headers, variant, self.generation))
    }
}

/// Caller passthrough identity headers, verbatim; a caller
/// user-agent rides only when it is an opencode UA.
fn passthrough_headers(caller: Option<&BTreeMap<String, Vec<String>>>) -> BTreeMap<String, String> {
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    if let Some(caller) = caller {
        for name in PASSTHROUGH_HEADERS {
            let value = header_get(caller, name);
            if value.is_empty() {
                continue;
            }
            if name == "user-agent" {
                if value.starts_with("opencode/") {
                    headers.insert("User-Agent".to_string(), value.to_string());
                }
            } else {
                headers.insert(name.to_string(), value.to_string());
            }
        }
    }
    headers
}
