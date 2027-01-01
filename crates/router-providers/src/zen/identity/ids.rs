use std::collections::BTreeMap;

const OPENCODE_UA_FALLBACK: &str = "latest/2.1.3/cli";
const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// UA pool indexed by `rotation_count % len`.
const ZEN_UA_POOL: [&str; 3] = [
    "opencode/latest/2.1.3/cli",
    "opencode/latest/2.6.4/cli",
    "opencode/local/2.6.4/cli",
];

/// The opencode UA under an env pin: `opencode/<pin>`, pin already
/// prefixed kept, empty pin is the fallback.
#[must_use]
pub fn open_code_ua(ua_env: &str) -> String {
    let pin = ua_env.trim();
    if pin.is_empty() {
        return format!("opencode/{OPENCODE_UA_FALLBACK}");
    }
    if pin.starts_with("opencode/") {
        pin.to_string()
    } else {
        format!("opencode/{pin}")
    }
}

/// UA for a rotation count: env pin wins over the pool.
///
/// # Errors
/// The recorded Go panic text for a negative count (pool index).
pub fn zen_ua_for_count(count: i64, ua_env: &str) -> Result<String, String> {
    if !ua_env.trim().is_empty() {
        return Ok(open_code_ua(ua_env));
    }
    let index = count % i64::try_from(ZEN_UA_POOL.len()).unwrap_or(3);
    usize::try_from(index)
        .ok()
        .and_then(|i| ZEN_UA_POOL.get(i))
        .map(|ua| (*ua).to_string())
        .ok_or_else(|| format!("runtime error: index out of range [{index}]"))
}

/// UA bound to a TLS fingerprint variant: one client
/// profile, UA index = variant % pool len.
#[must_use]
pub fn zen_ua_for_variant(variant: i64, ua_env: &str) -> String {
    if !ua_env.trim().is_empty() {
        return open_code_ua(ua_env);
    }
    let index = variant.rem_euclid(i64::try_from(ZEN_UA_POOL.len()).unwrap_or(3));
    ZEN_UA_POOL[usize::try_from(index).unwrap_or(0)].to_string()
}

/// Rotation kill switch: only `off` (trimmed, case-insensitive).
#[must_use]
pub fn zen_rotation_disabled(rotation_env: &str) -> bool {
    rotation_env.trim().eq_ignore_ascii_case("off")
}

/// 48-bit value as 12 lowercase hex digits, descending-layout time
/// component of session/request ids.
#[must_use]
pub fn time_hex_from(value: u64) -> String {
    let masked = value & ((1u64 << 48) - 1);
    let mut out = String::with_capacity(12);
    for i in 0..6 {
        let byte = (masked >> (40 - 8 * i)) & 0xff;
        {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
    }
    out
}

/// 14 random bytes as base62 (byte % 62), the id suffix.
#[must_use]
pub fn unstable_random(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|c| BASE62[usize::from(*c) % 62] as char)
        .collect()
}

/// Session id layout: `ses_` + inverted time hex + base62 suffix, so
/// ids sort descending by creation time.
#[must_use]
pub fn session_id_at(ts_millis: i64, counter: i64, random: &[u8]) -> String {
    let current = ts_millis
        .cast_unsigned()
        .wrapping_mul(0x1000)
        .wrapping_add(counter.cast_unsigned());
    format!("ses_{}{}", time_hex_from(!current), unstable_random(random))
}

/// Request id layout: `msg_` + time hex + base62 suffix.
#[must_use]
pub fn request_id_at(ts_millis: i64, random: &[u8]) -> String {
    let current = ts_millis
        .cast_unsigned()
        .wrapping_mul(0x1000)
        .wrapping_add(1);
    format!("msg_{}{}", time_hex_from(current), unstable_random(random))
}

/// Go `http.CanonicalHeaderKey`: first and post-dash letters upper,
/// rest lower; invalid field bytes leave the key unchanged.
#[must_use]
pub fn canonical_header_key(key: &str) -> String {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic() && b != b':') {
        return key.to_string();
    }
    let mut out = String::with_capacity(key.len());
    let mut upper = true;
    for ch in key.chars() {
        if upper {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push(ch.to_ascii_lowercase());
        }
        upper = ch == '-';
    }
    out
}

/// `http.Header.Get`: canonical-key lookup, first value, `""` absent.
#[must_use]
pub fn header_get<'a>(headers: &'a BTreeMap<String, Vec<String>>, name: &str) -> &'a str {
    headers
        .get(&canonical_header_key(name))
        .or_else(|| headers.get(&name.to_lowercase()))
        .and_then(|values| values.first())
        .map_or("", String::as_str)
}

/// Lowercase every key; a key already lowercase wins over a
/// canonical-case duplicate, as recorded.
#[must_use]
pub fn lower_header_clone(prev: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, values) in prev {
        let lower = key.to_lowercase();
        if lower == *key {
            out.insert(lower, values.clone());
        } else {
            out.entry(lower).or_insert_with(|| values.clone());
        }
    }
    out
}

/// Mint a fresh session id from OS randomness
/// (pool identities; never persisted as main identity).
#[must_use]
pub fn fresh_session_id(now: i64, counter: i64) -> String {
    let mut random = [0u8; 14];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        use std::io::Read as _;
        let _ = file.read_exact(&mut random);
    }
    if random.iter().all(|b| *b == 0) {
        let seed = u64::try_from(now).unwrap_or(0)
            ^ u64::try_from(counter)
                .unwrap_or(0)
                .wrapping_mul(0x9e37_79b9);
        for (i, byte) in random.iter_mut().enumerate() {
            *byte = u8::try_from((seed >> (i % 8 * 8)) & 0xff).unwrap_or(0)
                ^ u8::try_from(i).unwrap_or(0).wrapping_mul(0x9e);
        }
    }
    session_id_at(now, counter, &random)
}
