use std::net::IpAddr;
use std::path::Path;

use super::auth::rfc3339_ms;
use super::store::KeyStore;
use super::{Outcome, error};

#[must_use]
pub fn doctor_line(data_dir: &Path) -> String {
    use std::fmt::Write as _;

    let path = KeyStore::db_path(data_dir);
    if !path.exists() {
        return "keys: none (auth off until first key)".to_string();
    }
    match KeyStore::open(data_dir).and_then(|store| store.counts()) {
        Ok((0, _)) => "keys: none (auth off until first key)".to_string(),
        Ok((total, 0)) => format!(
            "keys: {total} stored, 0 active (WARNING enforcement on but no active key: \
             /v1 will 401 until a key is toggled on or created)"
        ),
        Ok((total, active)) => {
            let mut line = format!(
                "keys: {total} stored, {active} active (enforcement on: /v1 requires a key)"
            );
            // Governance counts only (never ids/secrets):
            // governed = any enforced limit or expiry set;
            // expired keys answer 401 like unknown secrets,
            // expiring = within 7 days. Budget spend counts
            // activity cost; free/unpriced turns cost 0, so a
            // budget over free lanes never trips (stated in
            // the policy modal + PORTING).
            if let Ok(store) = KeyStore::open(data_dir)
                && let Ok(rows) = store.rows()
            {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
                let governed = rows
                    .iter()
                    .filter(|r| {
                        super::ops::resolve_row(&store, r).any() || !r.expires_at.is_empty()
                    })
                    .count();
                let mut expired = 0_usize;
                let mut expiring = 0_usize;
                for row in &rows {
                    if row.expires_at.is_empty() {
                        continue;
                    }
                    match rfc3339_ms(&row.expires_at) {
                        Some(at) if now_ms > at => expired += 1,
                        Some(at) if at - now_ms <= 7 * crate::governance::DAY_MS => expiring += 1,
                        Some(_) => {}
                        None => expired += 1,
                    }
                }
                if governed > 0 || expired > 0 || expiring > 0 {
                    let _ = write!(
                        line,
                        "; governance: {governed} governed, \
                         {expired} expired, {expiring} expiring<=7d"
                    );
                }
            }
            line
        }
        Err(e) => format!("keys: ERROR reading {}: {e}", path.display()),
    }
}

/// 500 outcome when the keys DB could not open at startup.
#[must_use]
pub fn store_unavailable(reason: Option<&str>) -> Outcome {
    error(
        500,
        &format!(
            "keys store unavailable: {}",
            reason.unwrap_or("unknown error")
        ),
    )
}

/// Loopback guard for `/api/keys*` (Pax round-2 blocker;
/// 1a-iii augments it with the session alternative at the
/// edge, this peer check itself stays). Pure: the actix
/// edge passes peer + headers.
/// `Err` is a 403 in the existing error envelope. Rules:
/// peer loopback (unknown fails closed); `Host` a
/// loopback/localhost authority; `Origin`/`Referer`, when
/// present, same authority as `Host`; `Sec-Fetch-Site`, when
/// present, `same-origin` or `none`. Absent origin headers
/// pass (curl/device probe, non-browser loopback callers).
///
/// # Errors
/// The 403 `Outcome` naming the first failed rule: peer missing
/// or non-loopback, `Host` missing or not a loopback authority,
/// `Sec-Fetch-Site` present and neither `same-origin` nor `none`, or
/// `Origin`/`Referer` present and not same-origin with `Host`.
pub fn guard(
    peer: Option<IpAddr>,
    host: Option<&str>,
    origin: Option<&str>,
    referer: Option<&str>,
    sec_fetch_site: Option<&str>,
) -> Result<(), Outcome> {
    let forbidden = |why: &str| {
        Err(error(
            403,
            &format!("keys API requires a loopback peer or a dashboard session: {why}"),
        ))
    };
    match peer {
        Some(ip) if is_loopback(ip) => {}
        Some(_) => return forbidden("non-loopback peer"),
        None => return forbidden("peer address unknown"),
    }
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return forbidden("missing Host header");
    };
    if !host_is_loopback(host) {
        return forbidden("Host is not loopback");
    }
    if let Some(site) = sec_fetch_site.map(str::trim).filter(|v| !v.is_empty())
        && !matches!(site, "same-origin" | "none")
    {
        return forbidden("cross-origin fetch");
    }
    for (name, value) in [("Origin", origin), ("Referer", referer)] {
        if let Some(value) = value.map(str::trim).filter(|v| !v.is_empty())
            && !origin_matches_host(value, host)
        {
            return forbidden(&format!("{name} is not same-origin"));
        }
    }
    Ok(())
}

#[must_use]
pub fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Hostname part of an authority (`host`, `host:port`,
/// `[::1]:port`), lowercased; `None` on userinfo/garbage.
fn authority_host(authority: &str) -> Option<String> {
    let authority = authority.trim();
    if authority.is_empty() || authority.contains('@') || authority.contains('/') {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        if !tail.is_empty()
            && !tail
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        return Some(host.to_ascii_lowercase());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
        _ => (authority, None),
    };
    let _ = port;
    if host.is_empty() || host.contains(':') {
        return None;
    }
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

pub fn host_is_loopback(host: &str) -> bool {
    let Some(name) = authority_host(host) else {
        return false;
    };
    name == "localhost"
        || name.ends_with(".localhost")
        || name.parse::<IpAddr>().is_ok_and(is_loopback)
}

/// `Origin`/`Referer` value must be http(s) with the same
/// authority as `Host` (port included; default-port spellings
/// of the same authority are not equated — the dashboard and
/// curl both send the authority they dialed).
#[must_use]
pub fn origin_matches_host(value: &str, host: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.eq_ignore_ascii_case(host.trim())
}
