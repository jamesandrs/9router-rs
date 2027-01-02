//! Shared HTTP extractors, `AppState`, and state construction.

use crate::{
    BTreeSet, Config, HeaderMap, HttpRequest, HttpResponse, Mutex, Responder, Value,
    ZenIdentityStore, activity, auth, evals, failover, governance, guardrails, keys, kilo, now_ms,
    pricing_overlay_from_raw, providers, raw_config_map, web,
};

/// Every handler answers this; alias keeps signatures terse.
pub(crate) type Response = HttpResponse;

/// JSON response body (200, `application/json`), the shape the
/// dashboard cores produce.
pub(crate) struct Json<T>(pub(crate) T);

impl Json<Value> {
    pub(crate) fn into_response(self) -> Response {
        HttpResponse::Ok()
            .content_type("application/json")
            .body(self.0.to_string())
    }
}

impl Responder for Json<Value> {
    type Body = actix_web::body::BoxBody;

    fn respond_to(self, _req: &HttpRequest) -> Response {
        self.into_response()
    }
}

/// Shared application state extractor: the one `Arc<AppState>`
/// created at startup, cloned into every worker (actix app data
/// is shared, never per-worker state).
pub(crate) struct State(pub(crate) std::sync::Arc<AppState>);

impl actix_web::FromRequest for State {
    type Error = actix_web::Error;
    type Future = std::future::Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _payload: &mut actix_web::dev::Payload) -> Self::Future {
        let state = req
            .app_data::<web::Data<std::sync::Arc<AppState>>>()
            .expect("app state registered")
            .get_ref()
            .clone();
        std::future::ready(Ok(Self(state)))
    }
}

/// Request URI extractor (query string access for the cores).
pub(crate) struct Uri(pub(crate) actix_web::http::Uri);

impl Uri {
    pub(crate) fn query(&self) -> Option<&str> {
        self.0.query()
    }
}

impl actix_web::FromRequest for Uri {
    type Error = actix_web::Error;
    type Future = std::future::Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _payload: &mut actix_web::dev::Payload) -> Self::Future {
        std::future::ready(Ok(Self(req.uri().clone())))
    }
}

/// Caller request headers, cloned out of the request.
#[derive(Clone)]
pub(crate) struct CallerHeaders(pub(crate) HeaderMap);

impl std::ops::Deref for CallerHeaders {
    type Target = HeaderMap;

    fn deref(&self) -> &HeaderMap {
        &self.0
    }
}

impl actix_web::FromRequest for CallerHeaders {
    type Error = actix_web::Error;
    type Future = std::future::Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _payload: &mut actix_web::dev::Payload) -> Self::Future {
        std::future::ready(Ok(Self(req.headers().clone())))
    }
}

pub(crate) struct AppState {
    pub(crate) store: tokio::sync::Mutex<ZenIdentityStore>,
    /// Provider-direct model sync state per lane (U2):
    /// last good synced list + attempt bookkeeping, loaded
    /// from `<data_dir>/provider-models.json`. Availability
    /// for routing/dashboard/`/v1/models` derives from it;
    /// never-synced lanes serve the labeled static fallback.
    pub(crate) model_sync: Mutex<crate::sync::models::Store>,
    /// Lanes with a sync in flight (single-flight per lane).
    pub(crate) syncing_lanes: Mutex<BTreeSet<String>>,
    pub(crate) kilo_config: kilo::Config,
    pub(crate) kilo_pacer: tokio::sync::Mutex<kilo::Pacer>,
    /// Zen identity pool (env-gated send path,
    /// conversation-root affinity; never quota escape).
    pub(crate) zen_pool: tokio::sync::Mutex<router_providers::zen_identity::IdentityPool>,
    /// Live stored config; dashboard writes replace it and
    /// persist `config.json`, so combo/settings changes apply
    /// without a restart.
    pub(crate) stored: Mutex<router_core::config_store::StoredConfig>,
    /// Live user-pricing overlay (`userModelPricing` settings),
    /// parsed at boot and replaced on every persisted write so
    /// a settings change prices the next turn without restart.
    pub(crate) pricing: Mutex<router_core::pricing::UserPricing>,
    /// Live models.dev synced-catalog pricing snapshot +
    /// sync bookkeeping (`sync::catalog`); cache load runs
    /// on a background thread at boot (bind first, static
    /// fallback until the swap), refreshed in background.
    pub(crate) synced: std::sync::Arc<Mutex<crate::sync::catalog::SyncedState>>,
    /// Console log filter level set from the dashboard
    /// (`None` = derive from `RUST_LOG`).
    pub(crate) console_level: Mutex<Option<String>>,
    /// Console clear epoch: bumped on clear so SSE streams
    /// emit Go's `{"type":"clear"}` frame.
    pub(crate) console_clear_epoch: Mutex<u64>,
    /// Cached version-check view + fetch stamp (ms).
    pub(crate) version_cache: Mutex<Option<(i64, Value)>>,
    pub(crate) cooldowns: Mutex<failover::Cooldowns>,
    /// Round-robin combo rotation counters by combo name.
    pub(crate) combo_rotation: Mutex<std::collections::BTreeMap<String, usize>>,
    pub(crate) config_invalid: bool,
    pub(crate) config_file: std::path::PathBuf,
    pub(crate) data_dir: std::path::PathBuf,
    pub(crate) activity: Mutex<activity::Store>,
    /// Client-key store (1a-i); `None` + `keys_error` when the
    /// DB cannot open — keys routes then 500 honestly instead
    /// of bricking the whole server.
    pub(crate) keys: Mutex<Option<keys::KeyStore>>,
    pub(crate) keys_error: Option<String>,
    /// Per-IP failed-auth backoff (1a-ii; bounds in `keys`).
    pub(crate) auth_backoff: Mutex<keys::AuthBackoff>,
    /// Per-key RPM + concurrency counters (governance G1;
    /// in-memory, restart resets windows).
    pub(crate) rate_limiter: std::sync::Arc<Mutex<governance::RateLimiter>>,
    /// Dashboard auth store (1a-iii); `None` + `auth_error`
    /// when the DB cannot open — dashboard + login then 503
    /// fail-closed, health and `/v1` untouched.
    pub(crate) auth: Mutex<Option<auth::Store>>,
    pub(crate) auth_error: Option<String>,
    /// Failed dashboard-login backoff (separate from the
    /// client-key backoff; bounds in `auth`).
    pub(crate) login_backoff: Mutex<auth::LoginBackoff>,
    /// Argon2 verify/hash concurrency bound (2): excess
    /// login attempts answer 429 without verifying.
    pub(crate) verify_semaphore: std::sync::Arc<tokio::sync::Semaphore>,
    /// Effective bind IP (require-login-off refusal and
    /// restart-refusal warnings key off it).
    pub(crate) bind_ip: std::net::IpAddr,
    /// Smart-router session pins (`combo:session`, TTL/cap in
    /// `crate::forward::executor::SmartSticky`).
    pub(crate) smart_sticky: Mutex<crate::forward::executor::SmartSticky>,
    /// Guardrails policy/audit store (inbound enforcement). When
    /// the DB cannot open this is `None` with
    /// `guardrails_error` set: dashboard routes then 500
    /// honestly and the inbound tap fails open.
    pub(crate) guardrails: Mutex<Option<guardrails::Store>>,
    pub(crate) guardrails_error: Option<String>,
    /// Credential vault (1b); rotate swaps the master key.
    pub(crate) vault: Mutex<router_core::vault::Vault>,
    /// Custom provider store (C1); `None` + error when the DB
    /// cannot open — custom routes then 500 honestly.
    pub(crate) providers: Mutex<Option<providers::Store>>,
    pub(crate) providers_error: Option<String>,
    /// Per-connection custom-node cooldown parks (C2b,
    /// in-memory; connection id -> until ms).
    pub(crate) custom_cooldowns: Mutex<std::collections::BTreeMap<String, i64>>,
    /// Eval suites/runs store (G5); `None` + error when the
    /// DB cannot open — eval routes then 500 honestly.
    pub(crate) evals: Mutex<Option<evals::Store>>,
    pub(crate) evals_error: Option<String>,
    /// Warp MASQUE supervisor (W2); inert until warp is
    /// enabled in stored config for the lane.
    pub(crate) warp: std::sync::Arc<crate::warp::supervisor::Supervisor>,
}

impl AppState {
    pub(crate) fn park_connection(
        &self,
        id: &str,
        status: u16,
        retry_after: Option<i64>,
        banned: bool,
    ) {
        failover::mark_connection_cooling(
            &self.custom_cooldowns,
            id,
            now_ms() + failover::connection_park_ms(status, retry_after, banned),
        );
    }
    pub(crate) fn clear_connection_park(&self, id: &str) {
        failover::clear_connection_cooling(&self.custom_cooldowns, id);
    }
    pub(crate) fn ready_first_ids(&self, ids: Vec<String>) -> Vec<String> {
        failover::ready_first(&self.custom_cooldowns, ids, now_ms())
    }
    pub(crate) fn connection_banned(&self, id: &str) -> bool {
        self.providers
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|store| store.oauth_last_error(id)))
            .is_some_and(|e| failover::banned_signal(&e))
    }
    pub(crate) fn mark_banned(&self, id: &str, message: &str) {
        self.park_connection(id, 403, None, true);
        if let Ok(mut guard) = self.providers.lock()
            && let Some(store) = guard.as_mut()
        {
            store.oauth_mark_last_error(id, message, now_ms());
        }
    }
    pub(crate) fn park_reply(&self, id: &str, status: u16, body: &[u8], retry_after: Option<i64>) {
        let text = String::from_utf8_lossy(body);
        if failover::banned_signal(&text) {
            self.mark_banned(id, &text);
        } else {
            self.park_connection(id, status, retry_after, false);
        }
    }
    pub(crate) fn walk_ids(&self, ids: Vec<String>) -> Vec<String> {
        self.ready_first_ids(
            ids.into_iter()
                .filter(|id| !self.connection_banned(id))
                .collect(),
        )
    }
    pub(crate) fn ordered_accounts<T: Clone>(
        &self,
        accounts: Vec<T>,
        id: impl Fn(&T) -> &str,
    ) -> Vec<T> {
        let accounts: Vec<T> = accounts
            .into_iter()
            .filter(|c| !self.connection_banned(id(c)))
            .collect();
        self.ready_first_ids(accounts.iter().map(|c| id(c).to_string()).collect())
            .iter()
            .filter_map(|want| accounts.iter().find(|c| id(c) == want).cloned())
            .collect()
    }
    pub(crate) fn clear_banned(&self, id: &str) {
        self.clear_connection_park(id);
        if let Ok(mut guard) = self.providers.lock()
            && let Some(store) = guard.as_mut()
            && failover::banned_signal(&store.oauth_last_error(id))
        {
            store.oauth_clear_last_error(id, now_ms());
        }
    }
}

/// Clone of the live stored config (dashboard writes swap
/// it under the lock; readers take a snapshot).
pub(crate) fn stored_snapshot(state: &AppState) -> router_core::config_store::StoredConfig {
    state.stored.lock().map_or_else(
        |_| router_core::config_store::default_config(),
        |g| g.clone(),
    )
}

/// Build the shared state (once; every actix worker clones the
/// same `Arc`, so catalog/cooldowns/activity/config swaps are
/// process-wide exactly as before the migration).
pub(crate) fn build_state(config: &Config) -> std::sync::Arc<AppState> {
    // Kilo key/models: env wins, stored config file is the
    // fallback (same precedence as bind/port).
    let env = |key: &str| router_core::config::env::value(key);
    let kilo_key = env("ROUTER_KILO_API_KEY").or_else(|| {
        (!config.stored.kilo_api_key.is_empty()).then(|| config.stored.kilo_api_key.clone())
    });
    let kilo_models = env("ROUTER_KILO_MODELS").or_else(|| {
        (!config.stored.kilo_models.is_empty()).then(|| config.stored.kilo_models.join(","))
    });
    let kilo_config = kilo::Config::resolve(
        "",
        &[],
        kilo_key.as_deref(),
        kilo_models.as_deref(),
        env("ROUTER_KILO_FREE_PACE_MS").as_deref(),
    );
    // Fresh-install reading BEFORE keys/activity creation
    // below would make every install look existing.
    let fresh = auth::fresh_install(&config.data_dir);
    let (auth_store, auth_error) =
        match auth::Store::open_with_vault(&config.data_dir, Some(fresh), config.vault.clone()) {
            Ok(store) => (Some(store), None),
            Err(error) => (None, Some(error)),
        };
    let (keys_store, keys_error) = match keys::KeyStore::open(&config.data_dir) {
        Ok(store) => (Some(store), None),
        Err(error) => (None, Some(error)),
    };
    let (guardrails_store, guardrails_error) = match guardrails::Store::open(&config.data_dir) {
        Ok(store) => {
            // Audit retention on serve-open (best-effort,
            // fail-open; count only, never matched text).
            match store.prune_logs_at(now_ms()) {
                Ok(pruned) if pruned > 0 => {
                    tracing::info!(pruned, "guardrails audit retention pruned rows");
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "guardrails audit retention prune failed");
                }
            }
            (Some(store), None)
        }
        Err(error) => (None, Some(error)),
    };
    let (providers_store, providers_error) =
        match providers::Store::open(&config.data_dir, config.vault.clone()) {
            Ok(store) => (Some(store), None),
            Err(error) => (None, Some(error)),
        };
    let (evals_store, evals_error) = match evals::Store::open(&config.data_dir) {
        Ok(store) => (Some(store), None),
        Err(error) => (None, Some(error)),
    };
    // Catalog cache parse is off the bind path (13k rows
    // on a slow phone = tens of seconds before listening);
    // static fallback prices until the loader swaps in.
    let synced = std::sync::Arc::new(Mutex::new(crate::sync::catalog::SyncedState::default()));
    crate::sync::catalog::load_cache_async(config.data_dir.clone(), std::sync::Arc::clone(&synced));
    std::sync::Arc::new(AppState {
        store: tokio::sync::Mutex::new(ZenIdentityStore::new(config.data_dir.clone())),
        model_sync: Mutex::new(crate::sync::models::Store::load(&config.data_dir)),
        syncing_lanes: Mutex::new(BTreeSet::new()),
        kilo_pacer: tokio::sync::Mutex::new(kilo::Pacer::new(kilo_config.pace_ms)),
        zen_pool: tokio::sync::Mutex::new(router_providers::zen_identity::IdentityPool::new(4)),
        kilo_config,
        stored: Mutex::new(config.stored.clone()),
        pricing: Mutex::new(pricing_overlay_from_raw(&raw_config_map(&config.stored))),
        synced,
        console_level: Mutex::new(None),
        console_clear_epoch: Mutex::new(0),
        version_cache: Mutex::new(None),
        cooldowns: Mutex::new(failover::Cooldowns::new()),
        combo_rotation: Mutex::new(std::collections::BTreeMap::new()),
        config_invalid: config.config_invalid,
        config_file: router_core::config_store::config_file(&config.data_dir),
        data_dir: config.data_dir.clone(),
        activity: Mutex::new(activity::Store::open(&config.data_dir)),
        keys: Mutex::new(keys_store),
        keys_error,
        auth_backoff: Mutex::new(keys::AuthBackoff::new()),
        rate_limiter: std::sync::Arc::new(Mutex::new(governance::RateLimiter::new())),
        auth: Mutex::new(auth_store),
        auth_error,
        login_backoff: Mutex::new(auth::LoginBackoff::new()),
        verify_semaphore: std::sync::Arc::new(tokio::sync::Semaphore::new(2)),
        bind_ip: config.bind.ip(),
        smart_sticky: Mutex::new(crate::forward::executor::SmartSticky::new()),
        guardrails: Mutex::new(guardrails_store),
        guardrails_error,
        vault: Mutex::new(config.vault.clone()),
        providers: Mutex::new(providers_store),
        providers_error,
        custom_cooldowns: Mutex::new(std::collections::BTreeMap::new()),
        evals: Mutex::new(evals_store),
        evals_error,
        warp: crate::warp::supervisor::Supervisor::new(&config.data_dir),
    })
}
