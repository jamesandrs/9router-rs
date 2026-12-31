use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

// ---------- SSRF classification ----------

pub(super) fn metadata_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(
        host.as_str(),
        "metadata.google.internal" | "metadata" | "instance-data"
    )
}

/// `IPv4` addresses embedded in a transition-form `IPv6`
/// address: mapped (`::ffff:a.b.c.d`), compatible
/// (`::a.b.c.d`), NAT64 well-known (`64:ff9b::a.b.c.d`),
/// 6to4 (`2002:WWXX:YYZZ::`), Teredo (`2001:0000::/32`:
/// server plain in bits 32..64, client XOR-obfuscated in
/// the last 32 bits). Each embedded address is judged by
/// the `IPv4` rules, so a transition form cannot smuggle
/// a metadata/private/reserved target past the classifier.
pub(crate) fn embedded_ipv4(v6: Ipv6Addr) -> Vec<Ipv4Addr> {
    let seg = v6.segments();
    let tail = Ipv4Addr::new(
        u8::try_from(seg[6] >> 8).unwrap_or(0),
        u8::try_from(seg[6] & 0xff).unwrap_or(0),
        u8::try_from(seg[7] >> 8).unwrap_or(0),
        u8::try_from(seg[7] & 0xff).unwrap_or(0),
    );
    if seg[..5] == [0, 0, 0, 0, 0] && (seg[5] == 0xffff || seg[5] == 0) {
        // Mapped / compatible; ::1 and :: are loopback /
        // unspecified, judged as v6, not as 0.0.0.1/0.0.0.0.
        if v6.is_loopback() || v6.is_unspecified() {
            return Vec::new();
        }
        return vec![tail];
    }
    if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0] {
        return vec![tail];
    }
    if seg[0] == 0x2002 {
        return vec![Ipv4Addr::new(
            u8::try_from(seg[1] >> 8).unwrap_or(0),
            u8::try_from(seg[1] & 0xff).unwrap_or(0),
            u8::try_from(seg[2] >> 8).unwrap_or(0),
            u8::try_from(seg[2] & 0xff).unwrap_or(0),
        )];
    }
    if seg[0] == 0x2001 && seg[1] == 0 {
        let server = Ipv4Addr::new(
            u8::try_from(seg[2] >> 8).unwrap_or(0),
            u8::try_from(seg[2] & 0xff).unwrap_or(0),
            u8::try_from(seg[3] >> 8).unwrap_or(0),
            u8::try_from(seg[3] & 0xff).unwrap_or(0),
        );
        let client = Ipv4Addr::from(!u32::from(tail));
        return vec![server, client];
    }
    Vec::new()
}

/// Classify one dial address. `Ok` = dialable under the
/// operator-hook policy; `Err(category)` = blocked.
/// Loopback allowed; metadata/link-local/unspecified/
/// multicast/broadcast always blocked; private
/// non-loopback blocked unless `allow_private`.
///
/// # Errors
/// With the blocking category as a static string: metadata,
/// link-local, unspecified/multicast/broadcast (non-routable), or
/// private non-loopback while `allow_private` is false. Loopback and
/// ordinary public addresses are `Ok`; `IPv4`-mapped `IPv6` is judged by
/// its `IPv4` form.
pub fn classify_ip(ip: IpAddr, allow_private: bool) -> Result<(), &'static str> {
    match ip {
        IpAddr::V4(v4) => classify_v4(v4, allow_private),
        IpAddr::V6(v6) => {
            // Transition forms are judged by every embedded
            // IPv4 address (mapped/compatible/NAT64/6to4/
            // Teredo); a blocked embedding blocks the dial.
            for embedded in embedded_ipv4(v6) {
                classify_v4(embedded, allow_private)?;
            }
            if v6.is_loopback() {
                return Ok(());
            }
            // Local-use NAT64 64:ff9b:1::/48 only exists
            // inside a private realm: private, not public.
            if v6.segments()[0] == 0x0064
                && v6.segments()[1] == 0xff9b
                && v6.segments()[2] == 0x0001
                && !allow_private
            {
                return Err("private address blocked (set ALLOW_PRIVATE_NETWORKING=1)");
            }
            // fe80::/10 link-local (incl. cloud metadata
            // fd00:ec2::254 is ULA, caught by private below;
            // the well-known metadata v6 is named here).
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return Err("link-local address blocked");
            }
            if v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254) {
                return Err("metadata address blocked");
            }
            if v6.is_unspecified() || v6.is_multicast() {
                return Err("non-routable address blocked");
            }
            // fc00::/7 unique-local = private.
            if (v6.segments()[0] & 0xfe00) == 0xfc00 && !allow_private {
                return Err("private address blocked (set ALLOW_PRIVATE_NETWORKING=1)");
            }
            Ok(())
        }
    }
}

fn classify_v4(v4: Ipv4Addr, allow_private: bool) -> Result<(), &'static str> {
    if v4.is_loopback() {
        return Ok(());
    }
    if v4 == Ipv4Addr::new(169, 254, 169, 254) || v4 == Ipv4Addr::new(100, 100, 100, 200) {
        return Err("metadata address blocked");
    }
    if v4.is_link_local() {
        return Err("link-local address blocked");
    }
    if v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() {
        return Err("non-routable address blocked");
    }
    // Reserved / special-use ranges that are never a
    // public dial target, blocked even with private
    // networking allowed: 0.0.0.0/8 ("this network",
    // routes to localhost on some stacks), 192.0.0.0/24
    // (IETF special registry, incl. NAT64/DNS64 and the
    // 192.0.0.192 metadata address), 240.0.0.0/4
    // (reserved, incl. broadcast).
    let octets = v4.octets();
    if octets[0] == 0 || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0) || octets[0] >= 240
    {
        return Err("non-routable address blocked");
    }
    // CGNAT 100.64/10 counts as private for hook dials.
    let cgnat = v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]);
    if (v4.is_private() || cgnat) && !allow_private {
        return Err("private address blocked (set ALLOW_PRIVATE_NETWORKING=1)");
    }
    Ok(())
}

pub(crate) fn allow_private_from_env() -> bool {
    router_core::config::env::value("ALLOW_PRIVATE_NETWORKING")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Parsed hook URL pieces needed for the pinned dial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookUrl {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    /// Path + query, for manual redirect resolution.
    pub(crate) path_query: String,
    /// Original URL for the request line / TLS SNI + Host.
    pub(crate) full: String,
}

pub(crate) fn parse_hook_url(url: &str) -> Result<HookUrl, &'static str> {
    let (scheme, rest) = url.split_once("://").ok_or("hook url is not absolute")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("hook url scheme blocked");
    }
    // Userinfo would ride in the URL; Go allows it, but it
    // is a credential-in-URL footgun in logs we refuse to
    // carry — operator tokens belong in the path/query.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return Err("hook url userinfo blocked");
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let (host, tail) = stripped.split_once(']').ok_or("hook url host invalid")?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| "hook url port invalid")?,
            None if tail.is_empty() => default_port(&scheme),
            None => return Err("hook url authority invalid"),
        };
        (host.to_string(), port)
    } else if let Some((host, p)) = authority.rsplit_once(':') {
        (
            host.to_string(),
            p.parse::<u16>().map_err(|_| "hook url port invalid")?,
        )
    } else {
        (authority.to_string(), default_port(&scheme))
    };
    if host.is_empty() {
        return Err("hook url host missing");
    }
    let path_query = if authority_end < rest.len() && rest.as_bytes()[authority_end] == b'/' {
        rest[authority_end..]
            .split('#')
            .next()
            .unwrap_or("/")
            .to_string()
    } else {
        "/".to_string()
    };
    Ok(HookUrl {
        scheme,
        host,
        port,
        path_query,
        full: url.to_string(),
    })
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

/// Resolve a redirect `Location` against the current URL
/// (absolute, scheme-relative, root-relative, relative).
pub(super) fn resolve_redirect(current: &HookUrl, location: &str) -> String {
    let location = location.trim();
    if location.contains("://") {
        return location.to_string();
    }
    let authority = if current.host.contains(':') {
        format!("[{}]:{}", current.host, current.port)
    } else {
        format!("{}:{}", current.host, current.port)
    };
    if let Some(rest) = location.strip_prefix("//") {
        return format!("{}://{rest}", current.scheme);
    }
    if location.starts_with('/') {
        return format!("{}://{authority}{location}", current.scheme);
    }
    let base_dir = current
        .path_query
        .rsplit_once('/')
        .map_or("/", |(dir, _)| dir);
    format!("{}://{authority}{base_dir}/{location}", current.scheme)
}

/// Resolve + validate + pin: returns the socket address
/// the dial is pinned to. Every resolved address must
/// pass classification (a mixed public/private answer is
/// a rebinding attempt, refused whole).
pub(crate) async fn resolve_pinned(
    url: &HookUrl,
    allow_private: bool,
) -> Result<SocketAddr, &'static str> {
    if metadata_hostname(&url.host) {
        return Err("metadata hostname blocked");
    }
    if let Ok(ip) = url.host.parse::<IpAddr>() {
        classify_ip(ip, allow_private)?;
        return Ok(SocketAddr::new(ip, url.port));
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((url.host.as_str(), url.port))
        .await
        .map_err(|_| "hook host resolution failed")?
        .collect();
    if addrs.is_empty() {
        return Err("hook host resolution failed");
    }
    for addr in &addrs {
        classify_ip(addr.ip(), allow_private)?;
    }
    Ok(addrs[0])
}
