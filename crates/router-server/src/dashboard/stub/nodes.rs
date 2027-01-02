use super::input::{parse_object, parse_object_or_null, typed_string_fields};
use crate::dashboard::writes::{WriteOutcome, error, ok_no_write};
use serde_json::{Map, Value, json};

// ---------- provider nodes: validate / availability ----------

/// Alias spellings (`ProviderAliasMap` keys), for the
/// availability reason wording only.
const ALIAS_PREFIXES: &[&str] = &[
    "orca",
    "b-ai",
    "agnes-ai",
    "atria-asi",
    "dahl-inference",
    "thh",
    "th",
    "aai",
    "au",
    "ag",
    "agy",
    "antigravity",
    "antigravity-cli",
    "agcpy",
    "ocacp",
    "ali",
    "ali-tp",
    "alii",
    "alitp",
    "qc",
    "qctp",
    "qwen-cloud",
    "ant",
    "ark",
    "az",
    "bb",
    "bfl",
    "bpm",
    "brave",
    "br",
    "aws-bedrock",
    "brx",
    "bedrock-grok",
    "cb",
    "cbai",
    "cgt",
    "chatgpt-plan",
    "siwc",
    "wb",
    "work-buddy",
    "tencent-workbuddy",
    "cc",
    "cd",
    "cf",
    "ch",
    "cl",
    "cmc",
    "cmc-go",
    "cmc-goat",
    "cp",
    "cu",
    "cx",
    "dg",
    "ds",
    "ds-web",
    "sp",
    "el",
    "fal",
    "fb",
    "fish",
    "fl",
    "fp",
    "freepi",
    "fw",
    "gb",
    "gc",
    "gweb",
    "gcli",
    "gaip",
    "gh",
    "gl",
    "glmcn",
    "gpse",
    "gq",
    "grok-build",
    "gw",
    "uc",
    "veo-free",
    "hf",
    "hyp",
    "if",
    "jina",
    "kc",
    "ki",
    "km",
    "kr",
    "mimo",
    "mm",
    "mmc",
    "mmg",
    "mmf",
    "nb",
    "muse-ai",
    "meta-model-api",
    "muse-code",
    "muse-subscription",
    "systemone",
    "drex",
    "ne",
    "nous-portal",
    "nous-research",
    "ns",
    "nv",
    "oa",
    "od",
    "oc",
    "ocg",
    "ocz",
    "or",
    "pa",
    "polly",
    "pplx",
    "pplx-agent",
    "pplx-responses",
    "pw",
    "qd",
    "qdcn",
    "qdteam",
    "runway",
    "stability",
    "syn",
    "synthetic-new",
    "tg",
    "vali",
    "vercel",
    "vn",
    "xmtp",
    "af",
    "bzl",
    "dx",
    "oad",
    "bm",
    "cbcn",
    "dv",
    "hunyuan",
    "kgw",
    "ps",
    "qianfan",
    "samba",
    "tr",
    "totu",
    "marscode",
    "voyage",
    "vx",
    "vxp",
    "ws",
    "xq",
    "zd",
    "atmo",
    "rc",
    "hc",
    "dr",
];

#[must_use]
pub fn node_id_literal(node_type: &str, api_type: &str) -> String {
    match node_type {
        "anthropic-compatible" => "anthropic-compatible".to_string(),
        "custom-embedding" => "custom-embedding".to_string(),
        _ => {
            let api = match api_type {
                "responses" | "custom-json" => api_type,
                _ => "chat",
            };
            format!("openai-compatible-{api}")
        }
    }
}

/// `POST /api/provider-nodes/availability`: Go's advisory
/// prefix/suffix check over the reserved set (no nodes exist
/// here, so nothing is taken by a node).
#[must_use]
pub fn node_availability(body: &str) -> WriteOutcome {
    let Some(payload) = parse_object(body) else {
        return error(400, "invalid JSON");
    };
    if !typed_string_fields(&payload, &["prefix", "urlSuffix", "type", "apiType"]) {
        return error(400, "invalid JSON");
    }
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let (prefix, suffix) = (text("prefix"), text("urlSuffix"));
    let node_type = {
        let value = text("type");
        if value.is_empty() {
            "openai-compatible".to_string()
        } else {
            value
        }
    };
    let api_type = {
        let value = text("apiType");
        if value.is_empty() {
            "chat".to_string()
        } else {
            value
        }
    };
    let prefix_result = if prefix.is_empty() {
        if node_type == "custom-embedding" {
            json!({
                "value": prefix,
                "status": "invalid",
                "reason": "Prefix is required for custom embedding providers.",
            })
        } else {
            json!({
                "value": prefix,
                "status": "automatic",
                "reason": "A prefix will be assigned automatically when you save.",
            })
        }
    } else if crate::dashboard::api::is_reserved_prefix(&prefix) {
        let lower = prefix.to_ascii_lowercase();
        let reason = if ALIAS_PREFIXES.contains(&lower.as_str()) {
            format!("Already used by provider alias \"{lower}\".")
        } else {
            format!("Already used by provider \"{lower}\".")
        };
        json!({ "value": prefix, "status": "taken", "reason": reason })
    } else {
        json!({ "value": prefix, "status": "available" })
    };
    let suffix_result = if suffix.is_empty() {
        json!({
            "value": suffix,
            "status": "random",
            "reason": "A random URL suffix will be assigned when you save.",
        })
    } else if let Err(reason) = validate_node_suffix(&suffix) {
        json!({ "value": suffix, "status": "invalid", "reason": reason })
    } else {
        let id = format!("{}-{suffix}", node_id_literal(&node_type, &api_type));
        if id.len() > 96 {
            json!({
                "value": suffix,
                "status": "invalid",
                "reason": "The provider id is too long.",
                "providerId": id,
            })
        } else {
            json!({ "value": suffix, "status": "available", "providerId": id })
        }
    };
    ok_no_write(json!({ "prefix": prefix_result, "urlSuffix": suffix_result }))
}

/// Go `validateNodeIDSuffix`.
///
/// # Errors
/// Suffix shape/length/literal refusal message.
pub fn validate_node_suffix(suffix: &str) -> Result<(), String> {
    if suffix.len() > 96 {
        return Err("URL suffix is too long (max 96 characters)".to_string());
    }
    let shape_ok = suffix.len() <= 64
        && suffix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !shape_ok {
        return Err(
            "URL suffix may only contain letters, numbers, dots, hyphens and underscores, and must start with a letter or number"
                .to_string(),
        );
    }
    for literal in [
        "openai-compatible",
        "anthropic-compatible",
        "custom-embedding",
    ] {
        if suffix.to_ascii_lowercase().starts_with(literal) {
            return Err(format!("URL suffix must not start with \"{literal}\""));
        }
    }
    Ok(())
}

/// Parsed provider-node validate request after Go's pure
/// validation; the edge probes `probe_url` only when this
/// returns `Probe`.
pub enum NodeValidate {
    /// Answer this outcome directly (200 `{valid, error}`).
    Done(WriteOutcome),
    /// Probe `GET {base}/models` with the supplied key.
    /// `allow_private` is the explicit opt-in (auth-on is
    /// checked by the caller before honoring it).
    Probe {
        base_url: String,
        api_key: String,
        allow_private: bool,
    },
}

/// `POST /api/provider-nodes/validate` pure half: required
/// fields, URL shape, cloud-metadata + private/SSRF guards.
/// Unlike Go there is no loopback-caller bypass (auth is
/// off, so every caller is untrusted) and no chat/embeddings
/// fallback probe — the edge only GETs `{base}/models`.
#[must_use]
pub fn node_validate(body: &str) -> NodeValidate {
    let done = |message: &str| {
        NodeValidate::Done(ok_no_write(json!({ "valid": false, "error": message })))
    };
    let payload = if body.trim().is_empty() {
        Map::new()
    } else {
        match parse_object_or_null(body) {
            Some(map) => map,
            None => return NodeValidate::Done(error(400, "invalid JSON")),
        }
    };
    if !typed_string_fields(
        &payload,
        &["baseUrl", "apiKey", "type", "modelId", "apiType"],
    ) {
        return NodeValidate::Done(error(400, "invalid JSON"));
    }
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let (base_url, api_key) = (text("baseUrl"), text("apiKey"));
    if base_url.is_empty() || api_key.is_empty() {
        return done("Base URL and API key required");
    }
    let Some(host) = http_url_host(&base_url) else {
        return done("Invalid URL format");
    };
    let allow_private = payload
        .get("allowPrivateNetworking")
        .and_then(crate::dashboard::api::parse_media_bool)
        .unwrap_or(false);
    if is_cloud_metadata_host(&host) || (is_private_host(&host) && !allow_private) {
        return done("URL not allowed");
    }
    NodeValidate::Probe {
        base_url,
        api_key,
        allow_private,
    }
}

/// Host of an absolute http(s) URL, lowercased, brackets
/// stripped; `None` for anything else (Go `isValidHTTPURL`).
#[must_use]
pub fn http_url_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return None;
    }
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    if host.is_empty() {
        return None;
    }
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// Cloud metadata hostnames/addresses (Go
/// `IsCloudMetadataURL` static half; DNS resolution of a
/// public name is the edge client's problem, and the
/// private-host guard below covers literal answers).
#[must_use]
pub fn is_cloud_metadata_host(host: &str) -> bool {
    if host == "metadata.google.internal" || host.ends_with(".metadata.google.internal") {
        return true;
    }
    for suffix in [".nip.io", ".sslip.io"] {
        if let Some(prefix) = host.strip_suffix(suffix) {
            let candidate = prefix.replace('-', ".");
            if let Ok(ip) = candidate.parse::<std::net::IpAddr>()
                && is_metadata_ip(ip)
            {
                return true;
            }
        }
    }
    if let Ok(number) = host.parse::<u32>() {
        return is_metadata_ip(std::net::IpAddr::V4(std::net::Ipv4Addr::from(number)));
    }
    host.parse::<std::net::IpAddr>().is_ok_and(is_metadata_ip)
}

fn is_metadata_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            (o[0] == 169 && o[1] == 254)
                || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200)
                || v4 == std::net::Ipv4Addr::new(192, 0, 0, 192)
        }
        std::net::IpAddr::V6(v6) => {
            let seg = v6.segments();
            (seg[0] & 0xffc0) == 0xfe80
                || v6
                    == "fd00:ec2::254"
                        .parse::<std::net::Ipv6Addr>()
                        .expect("literal")
        }
    }
}

/// Private/reserved literal host or blocked hostname (Go
/// `AssertPublicURL` static half).
#[must_use]
pub fn is_private_host(host: &str) -> bool {
    if matches!(host, "localhost" | "ip6-localhost" | "ip6-loopback")
        || [".internal", ".local", ".localhost"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            let o = v4.octets();
            o[0] == 0
                || o[0] == 10
                || o[0] == 127
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 169 && o[1] == 254)
                || (o[0] == 172 && (o[1] & 0xf0) == 16)
                || (o[0] == 192 && o[1] == 168)
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            let seg = v6.segments();
            if (seg[0] & 0xffc0) == 0xfe80 || (seg[0] & 0xfe00) == 0xfc00 {
                return true;
            }
            // IPv4-mapped / NAT64 / compatible tails recurse.
            if seg[..5] == [0, 0, 0, 0, 0] && (seg[5] == 0xffff || seg[5] == 0) {
                let tail = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    u8::try_from(seg[6] & 0xff).unwrap_or(0),
                    (seg[7] >> 8) as u8,
                    u8::try_from(seg[7] & 0xff).unwrap_or(0),
                );
                return is_private_host(&tail.to_string());
            }
            if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0] {
                let tail = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    u8::try_from(seg[6] & 0xff).unwrap_or(0),
                    (seg[7] >> 8) as u8,
                    u8::try_from(seg[7] & 0xff).unwrap_or(0),
                );
                return is_private_host(&tail.to_string());
            }
            false
        }
        Err(_) => false,
    }
}

/// Upstream error message from a probe body, bounded:
/// `OpenAI` envelope, `OVHcloud` flat `message`, or `detail`.
/// The provider's own wording names the remedy (`OVHcloud`
/// fresh-key 403 carries its generate/authorize URL);
/// a bare status label hid it (device 2027-01-02).
fn upstream_error_message(body: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let message = parsed
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| parsed.get("message").and_then(Value::as_str))
        .or_else(|| parsed.get("detail").and_then(Value::as_str))?
        .trim();
    if message.is_empty() {
        return None;
    }
    Some(message.chars().take(300).collect())
}

/// Verdict for a `{base}/models` probe status (Go messages,
/// upstream message appended when the body carries one).
#[must_use]
pub fn node_validate_verdict(status: u16, body: &str) -> Value {
    let upstream = upstream_error_message(body);
    let with_upstream = |base: &str| match &upstream {
        Some(message) => format!("{base}: {message}"),
        None => base.to_string(),
    };
    match status {
        200 => json!({ "valid": true }),
        401 | 403 => json!({
            "valid": false,
            "error": with_upstream("API key unauthorized"),
        }),
        404 => json!({
            "valid": false,
            "error": with_upstream(
                "/models endpoint not found - try chat validation with model ID",
            ),
        }),
        500..=599 => json!({
            "valid": false,
            "error": with_upstream("Server error - try again later"),
        }),
        other => json!({
            "valid": false,
            "error": with_upstream(&format!("Unexpected response ({other})")),
        }),
    }
}
