use std::net::IpAddr;

use super::COOKIE_NAME;

// ---------- route classification (gate) ----------

/// Gate class for one path (deny-default for `/api/*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteClass {
    /// No session ever: health, version, changelog, auth
    /// status/login/logout, require-login, setup (handler
    /// gates itself), tunnel status, SPA shell/assets.
    Public,
    /// Normal dashboard API: session when login is on.
    Dashboard,
    /// Always-protected: session even when login is off
    /// (auto-issued open-access sessions cover the
    /// login-off operator; client keys never count).
    AlwaysProtected,
    /// Prune/vacuum trio: Go's login-off exception.
    StorageMaintenance,
    /// Database export/import: session, or login-off/
    /// undecided loopback guard, with `x-9r-password`
    /// re-verified when a password is set.
    Database,
    /// `/dashboard/*` page: 302 to `/login` when gated.
    DashboardPage,
    /// Client-key engine lanes (`/v1/*`, `/responses`):
    /// unchanged by dashboard auth.
    Engine,
    /// Everything else (unknown paths 404 as before).
    Other,
}

fn normalized(path: &str) -> &str {
    if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    }
}

#[must_use]
pub fn classify(path: &str) -> RouteClass {
    let path = normalized(path);
    match path {
        "/health"
        | "/api/health"
        | "/api/version"
        | "/api/version/check"
        | "/api/changelog"
        | "/changelog"
        | "/api/auth/status"
        | "/api/auth/login"
        | "/api/auth/logout"
        | "/api/settings/require-login"
        | "/api/setup"
        | "/api/tunnel/status" => {
            return RouteClass::Public;
        }
        "/api/settings/database" => return RouteClass::Database,
        "/api/settings/database/prune"
        | "/api/settings/database/prune-usage"
        | "/api/settings/database/vacuum" => return RouteClass::StorageMaintenance,
        "/api/shutdown"
        | "/api/version/shutdown"
        | "/api/version/update"
        | "/api/system/restart"
        | "/admin/health/reset"
        | "/api/blocked-ips"
        | "/api/security/lockouts"
        | "/api/auth/totp" => return RouteClass::AlwaysProtected,
        _ => {}
    }
    if path.starts_with("/api/oauth/") && path.ends_with("/auto-import") {
        return RouteClass::AlwaysProtected;
    }
    if path == "/v1" || path.starts_with("/v1/") || path == "/responses" {
        return RouteClass::Engine;
    }
    if path == "/dashboard" || path.starts_with("/dashboard/") {
        return RouteClass::DashboardPage;
    }
    if path.starts_with("/api/") || path == "/api" || path.starts_with("/uploads/") {
        return RouteClass::Dashboard;
    }
    // SPA shell + assets + login/callback pages.
    if matches!(
        path,
        "/" | "/login"
            | "/callback"
            | "/media"
            | "/connections"
            | "/add"
            | "/combos"
            | "/analytics"
            | "/terminal"
            | "/keys"
            | "/settings"
            | "/providers"
            | "/usage"
            | "/quota"
            | "/favicon.ico"
            | "/favicon.svg"
            | "/logo.svg"
            | "/icons.svg"
            | "/sw.js"
            | "/manifest.webmanifest"
            | "/manifest.json"
    ) || path.starts_with("/assets/")
        || path.starts_with("/media-providers/")
        || path.starts_with("/providers/")
        || path.starts_with("/icons/")
    {
        return RouteClass::Public;
    }
    RouteClass::Other
}

/// CSRF check for mutating dashboard requests: `Origin`/
/// `Referer`, when present, must name the `Host` authority;
/// `Sec-Fetch-Site`, when present, must be `same-origin`
/// or `none`. Absent headers pass (curl/device probes);
/// `SameSite=Lax` is the first layer, this is the second.
#[must_use]
pub fn csrf_ok(
    host: Option<&str>,
    origin: Option<&str>,
    referer: Option<&str>,
    sec_fetch_site: Option<&str>,
) -> bool {
    if let Some(site) = sec_fetch_site.map(str::trim).filter(|v| !v.is_empty())
        && !matches!(site, "same-origin" | "none")
    {
        return false;
    }
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        // No Host to compare against: an Origin-bearing
        // mutation cannot prove same-origin.
        return origin.is_none_or(|v| v.trim().is_empty())
            && referer.is_none_or(|v| v.trim().is_empty());
    };
    for value in [origin, referer] {
        if let Some(value) = value.map(str::trim).filter(|v| !v.is_empty())
            && !crate::keys::origin_matches_host(value, host)
        {
            return false;
        }
    }
    true
}

// ---------- cookies ----------

/// One cookie value out of a `Cookie` header.
#[must_use]
pub fn cookie_value(header: Option<&str>, name: &str) -> Option<String> {
    header?.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key.trim() == name).then(|| value.trim().to_string())
    })
}

/// `Set-Cookie` for a fresh session. `ttl_secs: None` is
/// the `never` timeout (no `Max-Age`; server-side expiry
/// is likewise none, revocation still applies).
#[must_use]
pub fn session_cookie(token: &str, ttl_secs: Option<i64>, secure: bool) -> String {
    let mut cookie = format!("{COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/");
    if let Some(ttl) = ttl_secs {
        use std::fmt::Write as _;
        let _ = write!(cookie, "; Max-Age={ttl}");
    }
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

#[must_use]
pub fn clear_cookie(secure: bool) -> String {
    let mut cookie = format!("{COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Whether the session cookie gets `Secure`: explicit env
/// opt-in, or a loopback peer (a local TLS reverse proxy)
/// asserting `x-forwarded-proto: https`. A LAN peer's
/// forwarded header is never trusted.
#[must_use]
pub fn cookie_secure(peer: Option<IpAddr>, forwarded_proto: Option<&str>) -> bool {
    if router_core::config::env::value("AUTH_COOKIE_SECURE").is_some_and(|v| v == "true") {
        return true;
    }
    peer.is_some_and(crate::keys::is_loopback)
        && forwarded_proto.is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

/// `sessionTimeout` setting -> TTL ms (`None` = never).
/// Closed set validated on write; unknown stored values
/// fall back to the 24h default.
#[must_use]
pub fn session_ttl_ms(setting: Option<&str>) -> Option<i64> {
    match setting {
        Some("15m") => Some(15 * 60_000),
        Some("1h") => Some(3_600_000),
        Some("7d") => Some(7 * 86_400_000),
        Some("never") => None,
        _ => Some(86_400_000),
    }
}
