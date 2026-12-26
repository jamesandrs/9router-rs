//! TOTP second factor (RFC 6238), crypto half of unit T1.
//!
//! Wire behavior ported from 9router-go `internal/auth/totp.go`
//! @ `82f140b` (itself Pro-sourced; decolua JS has no TOTP):
//! SHA-1, 6 digits, 30s step, ±1 step skew, 20-byte base32
//! secret, 10 `XXXX-XXXX` backup codes stored as SHA-256
//! hashes, issuer/account `9Router`. Hardened divergences
//! (Jayden 2026-12-26, plan `totp-plan.md`): the secret is
//! vault-sealed at rest (store half, `store.rs`), verify
//! returns the matched counter so the store can enforce
//! single-use replay protection, and pending setup expires.
//! Endpoints/login wiring land in T2; the stub stays until
//! then. SHA-1 is the `RustCrypto` `sha1` crate; HMAC (RFC
//! 2104) and base32 (RFC 4648) are hand-rolled here, gated
//! by RFC 2202/4648/6238 vectors in the tests below.

use sha1::{Digest as _, Sha1};

use super::password::random_bytes;

/// Authenticator step (Go `TotpStepSeconds`).
pub(crate) const STEP_SECS: i64 = 30;
/// Code length (Go `TotpDigits`).
pub(crate) const DIGITS: usize = 6;
/// Pending setup lifetime; enable after this is refused and
/// the pending state cleared (Go never expires it).
pub(crate) const PENDING_TTL_MS: i64 = 10 * 60 * 1000;
/// Backup codes minted per setup (Go `backupCodeCount`).
pub(crate) const BACKUP_CODE_COUNT: usize = 10;
const ISSUER: &str = "9Router";
const B32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const BACKUP_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Setup failure the T2 handler maps to a status: already
/// enabled is Go's 400, unavailable (no usable master key)
/// and store failures are fail-closed 503s. Messages never
/// carry secret material.
#[derive(Debug)]
pub enum TotpError {
    AlreadyEnabled,
    Unavailable(String),
    Store(String),
}

impl std::fmt::Display for TotpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyEnabled => write!(f, "TOTP is already enabled"),
            Self::Unavailable(message) | Self::Store(message) => write!(f, "{message}"),
        }
    }
}
impl std::error::Error for TotpError {}

/// Status read for the GET handler / doctor (T2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TotpStatus {
    /// Flag set and a sealed secret present (Go login rule,
    /// applied uniformly).
    pub enabled: bool,
    pub backup_codes_remaining: i64,
    /// Pending setup present and unexpired.
    pub has_pending_setup: bool,
}

/// One-time setup material; only the hashes and the sealed
/// secret persist, this is shown once and dropped.
#[derive(Debug)]
pub struct TotpSetup {
    pub secret: String,
    pub otpauth_url: String,
    pub backup_codes: Vec<String>,
}

/// HMAC-SHA1 (RFC 2104) over the `sha1` crate.
fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let inner_hash = inner.finalize();
    let mut outer = Sha1::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner_hash);
    outer.finalize().into()
}

/// RFC 4648 base32, no padding (Go `b32` encoding).
fn b32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(5) * 8);
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = match chunk.len() {
            1 => 2,
            2 => 4,
            3 => 5,
            4 => 7,
            _ => 8,
        };
        for i in 0..chars {
            let shift = 35 - 5 * i;
            out.push(char::from(B32_ALPHABET[((n >> shift) & 31) as usize]));
        }
    }
    out
}

/// Go-tolerant decode: case-insensitive, space/tab/`=`/`-`
/// stripped. Anything else outside the alphabet, an empty
/// secret, or an impossible length fails closed (`None`).
fn b32_decode(secret: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = secret
        .trim()
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'=' | b'-'))
        .map(|b| b.to_ascii_uppercase())
        .collect();
    if clean.is_empty() {
        return None;
    }
    // Unpadded lengths mod 8 that cannot occur: 1, 3, 6.
    if matches!(clean.len() % 8, 1 | 3 | 6) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() * 5 / 8);
    for chunk in clean.chunks(8) {
        let mut n: u64 = 0;
        for &b in chunk {
            let value = B32_ALPHABET.iter().position(|&a| a == b)?;
            n = (n << 5) | u64::try_from(value).ok()?;
        }
        let bits = chunk.len() * 5;
        let bytes = bits / 8;
        // Trailing pad bits must be zero (Go rejects too).
        if bits % 8 != 0 && n & ((1u64 << (bits % 8)) - 1) != 0 {
            return None;
        }
        let shifted = n << (64 - bits);
        out.extend_from_slice(&shifted.to_be_bytes()[..bytes]);
    }
    Some(out)
}

/// Constant-time equality over fixed-length byte strings;
/// length mismatch is public shape, not secret.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 6-digit code for a counter (RFC 4226 dynamic truncation).
fn code_at(key: &[u8], counter: i64) -> String {
    let sum = hmac_sha1(key, &counter.to_be_bytes());
    let off = usize::from(sum[19] & 0x0f);
    let value = (u32::from(sum[off] & 0x7f) << 24)
        | (u32::from(sum[off + 1]) << 16)
        | (u32::from(sum[off + 2]) << 8)
        | u32::from(sum[off + 3]);
    format!("{:06}", value % 1_000_000)
}

/// Code for a base32 secret at `unix_secs` (Go `TotpCode`);
/// `None` on an undecodable secret.
#[cfg(test)]
#[must_use]
pub(crate) fn code(secret: &str, unix_secs: i64) -> Option<String> {
    let key = b32_decode(secret)?;
    Some(code_at(&key, unix_secs.div_euclid(STEP_SECS)))
}

/// Verify a submitted code at `now_ms`, ±1 step. Returns the
/// matched counter for replay enforcement; all three window
/// codes are computed and compared without early exit. The
/// code must be exactly 6 digits after whitespace removal
/// (Go shape rule).
#[must_use]
pub(crate) fn verify(secret: &str, submitted: &str, now_ms: i64) -> Option<i64> {
    let clean: String = submitted.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() != DIGITS || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let key = b32_decode(secret)?;
    let counter = (now_ms.div_euclid(1000)).div_euclid(STEP_SECS);
    let mut matched: Option<i64> = None;
    for delta in -1..=1 {
        let candidate = counter + delta;
        if candidate < 0 {
            continue;
        }
        if ct_eq(clean.as_bytes(), code_at(&key, candidate).as_bytes()) {
            matched = Some(matched.map_or(candidate, |prev: i64| prev.max(candidate)));
        }
    }
    matched
}

/// Fresh 20-byte base32 secret (Go `GenerateTotpSecret`).
///
/// # Errors
/// When `/dev/urandom` cannot supply the 20 bytes.
pub(crate) fn generate_secret() -> Result<String, String> {
    Ok(b32_encode(
        &random_bytes::<20>().map_err(|e| e.to_string())?,
    ))
}

/// Ten unique `XXXX-XXXX` backup codes (Go alphabet; byte%32
/// is uniform over the 32-char alphabet).
///
/// # Errors
/// When `/dev/urandom` cannot supply the code bytes.
pub(crate) fn generate_backup_codes() -> Result<Vec<String>, String> {
    let mut codes: Vec<String> = Vec::with_capacity(BACKUP_CODE_COUNT);
    while codes.len() < BACKUP_CODE_COUNT {
        let buf = random_bytes::<8>().map_err(|e| e.to_string())?;
        let raw: Vec<u8> = buf
            .iter()
            .map(|b| BACKUP_ALPHABET[usize::from(b % 32)])
            .collect();
        let code = format!(
            "{}-{}",
            String::from_utf8_lossy(&raw[..4]),
            String::from_utf8_lossy(&raw[4..])
        );
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    Ok(codes)
}

/// Stored form of a backup code: SHA-256 hex of the
/// dash/space/tab-stripped uppercase code (Go
/// `BackupCodeHash` normalization exactly).
#[must_use]
pub(crate) fn backup_hash(code: &str) -> String {
    let clean: String = code
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '-'))
        .collect::<String>()
        .to_uppercase();
    router_core::sha256::hex_digest(clean.as_bytes())
}

/// Whether a login submission should be treated as a backup
/// code: dash-containing (Go rule) or 8 alphanumeric chars
/// once separators are stripped (undashed paste; cannot
/// collide with a 6-digit TOTP code).
#[must_use]
pub(crate) fn looks_like_backup(code: &str) -> bool {
    let trimmed = code.trim();
    if trimmed.contains('-') {
        return true;
    }
    let clean: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    clean.len() == 8 && clean.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// otpauth URI, byte-identical to Go `OtpauthURL` with the
/// issuer as account (`9Router` needs no escaping).
#[must_use]
pub(crate) fn otpauth_url(secret: &str) -> String {
    format!(
        "otpauth://totp/{ISSUER}:{ISSUER}?secret={secret}\
         &issuer={ISSUER}&algorithm=SHA1&digits=6&period=30"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238 SHA-1 reference secret ("12345678901234567890"
    // base32), assembled in pieces as in the Go test.
    const RFC_KEY: &str = concat!("GEZDGNBV", "GY3TQOJQ", "GEZDGNBV", "GY3TQOJQ");

    #[test]
    fn rfc6238_vectors() {
        // Go's recorded set: 8-digit RFC vectors mod 10^6.
        for (unix, want) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
        ] {
            assert_eq!(code(RFC_KEY, unix).as_deref(), Some(want), "unix {unix}");
        }
    }

    #[test]
    fn hmac_sha1_rfc2202() {
        // Case 1: key 0x0b*20, "Hi There".
        let digest = hmac_sha1(&[0x0b; 20], b"Hi There");
        assert_eq!(
            super::super::password::hex(&digest),
            "b617318655057264e28bc0b6fb378c8ef146be00"
        );
        // Case 2: key "Jefe".
        let digest = hmac_sha1(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            super::super::password::hex(&digest),
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"
        );
        // Case 6: key longer than the block size (hashed first).
        let digest = hmac_sha1(
            &[0xaa; 80],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            super::super::password::hex(&digest),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
    }

    #[test]
    fn base32_rfc4648_and_tolerance() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(b32_encode(plain.as_bytes()), encoded);
            if !plain.is_empty() {
                assert_eq!(b32_decode(encoded).as_deref(), Some(plain.as_bytes()));
            }
        }
        // Lowercase / mixed / padded / spaced secrets decode.
        let lower = RFC_KEY.to_lowercase();
        assert_eq!(code(&lower, 59).as_deref(), Some("287082"));
        assert_eq!(
            code(&format!("{RFC_KEY}===="), 59).as_deref(),
            Some("287082")
        );
        assert_eq!(
            code("GEZD GNBV-GY3T QOJQ GEZDGNBVGY3TQOJQ", 59).as_deref(),
            Some("287082")
        );
        // Fail closed: bad alphabet, empty, impossible length,
        // nonzero pad bits.
        assert_eq!(b32_decode("not-base32!!"), None);
        assert_eq!(b32_decode(""), None);
        assert_eq!(b32_decode("M"), None);
        assert_eq!(b32_decode("MZ"), None);
    }

    #[test]
    fn verify_window_and_shape() {
        let now_ms = 2_000_000_000_000;
        let counter = 2_000_000_000 / STEP_SECS;
        let current = code(RFC_KEY, 2_000_000_000).unwrap();
        assert_eq!(verify(RFC_KEY, &current, now_ms), Some(counter));
        let prev = code(RFC_KEY, 2_000_000_000 - 30).unwrap();
        assert_eq!(verify(RFC_KEY, &prev, now_ms), Some(counter - 1));
        let next = code(RFC_KEY, 2_000_000_000 + 30).unwrap();
        assert_eq!(verify(RFC_KEY, &next, now_ms), Some(counter + 1));
        let two_back = code(RFC_KEY, 2_000_000_000 - 60).unwrap();
        assert_eq!(verify(RFC_KEY, &two_back, now_ms), None);
        assert_eq!(verify(RFC_KEY, "", now_ms), None);
        assert_eq!(verify(RFC_KEY, "28708", now_ms), None);
        assert_eq!(verify(RFC_KEY, "2870827", now_ms), None);
        assert_eq!(verify(RFC_KEY, "28708a", now_ms), None);
        assert_eq!(verify(RFC_KEY, "000000", now_ms), None);
        assert_eq!(
            verify(RFC_KEY, &format!("  {current}  "), now_ms),
            Some(counter)
        );
        assert_eq!(verify("JBSWY3DPEHPK3PXP", &current, now_ms), None);
        assert_eq!(verify("not-base32!!", &current, now_ms), None);
    }

    #[test]
    fn secret_and_backup_shapes() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..8 {
            let secret = generate_secret().unwrap();
            assert_eq!(secret.len(), 32);
            assert!(!secret.contains(['0', '1', '8', '9']));
            assert!(code(&secret, 59).is_some());
            assert!(seen.insert(secret));
        }
        let codes = generate_backup_codes().unwrap();
        assert_eq!(codes.len(), BACKUP_CODE_COUNT);
        let mut seen = std::collections::HashSet::new();
        for code in &codes {
            assert_eq!(code.len(), 9);
            assert_eq!(code.as_bytes()[4], b'-');
            assert!(
                code.bytes()
                    .filter(|b| *b != b'-')
                    .all(|b| BACKUP_ALPHABET.contains(&b))
            );
            assert!(seen.insert(code.clone()));
        }
    }

    #[test]
    fn backup_hash_normalizes() {
        let codes = generate_backup_codes().unwrap();
        let code = &codes[0];
        let want = backup_hash(code);
        assert_ne!(&want, code);
        for variant in [
            code.to_lowercase(),
            code.replace('-', ""),
            code.replace('-', " ").to_lowercase(),
            format!("  {}  ", code.to_lowercase()),
        ] {
            assert_eq!(backup_hash(&variant), want, "variant {variant}");
        }
        assert_ne!(backup_hash(code), backup_hash("XXXX-XXXX"));
        assert!(looks_like_backup(code));
        assert!(looks_like_backup(&code.replace('-', "")));
        assert!(!looks_like_backup("287082"));
        assert!(!looks_like_backup(""));
    }

    #[test]
    fn otpauth_url_exact() {
        assert_eq!(
            otpauth_url(RFC_KEY),
            format!(
                "otpauth://totp/9Router:9Router?secret={RFC_KEY}\
                 &issuer=9Router&algorithm=SHA1&digits=6&period=30"
            )
        );
    }
}

pub(super) mod store;
