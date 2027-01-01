//! Bun-exact TLS fingerprint for the Zen lane.
//!
//! OpenCode's free lane gates on the client looking like the real
//! OpenCode CLI, which runs on Bun. This builds a [wreq] client
//! (BoringSSL, the same TLS stack Bun uses) whose `ClientHello` matches
//! Bun's byte for byte in the fields fingerprinting reads:
//!
//! - JA4 `t13d1713h1`, JA3 hash `1523504b38f0fae0d881d4b6554aac1b`
//! - 17 ciphers and 13 extensions in Bun's exact order
//! - groups `X25519MLKEM768 / X25519 / P-256 / P-384`, MLKEM+X25519 shares
//! - ALPN `http/1.1` only
//!
//! Verified 2026-12-21 by local `ClientHello` capture against a Bun
//! capture. Do not verify through a public fingerprint echo service from
//! behind a TLS-intercepting proxy: it reports the proxy, not this client.
//! Any wreq/btls upgrade must re-run the local capture before release.

use wreq::tls::{AlpnProtocol, KeyShare, TlsOptions};

/// TLS options reproducing Bun's `ClientHello`.
#[must_use]
pub fn bun_tls_options() -> TlsOptions {
    bun_tls_options_variant(0)
}

/// Bun `ClientHello` under a 429-rotation fingerprint
/// variant (bansos `bunHelloSpec` parity): bit 0 drops
/// the MLKEM curve + key share, bit 1 drops the session
/// ticket extension. Variant 0 is the exact Bun hello;
/// the others are the recorded rotation shapes, so a
/// 429 identity rotation actually changes the TLS
/// fingerprint on the wire instead of only computing a
/// variant number nobody applied.
#[must_use]
pub fn bun_tls_options_variant(variant: i64) -> TlsOptions {
    let variant = variant & 3;
    let (curves, key_shares): (&str, &[KeyShare]) = if variant & 1 == 0 {
        (
            "X25519MLKEM768:X25519:P-256:P-384",
            &[KeyShare::X25519_MLKEM768, KeyShare::X25519],
        )
    } else {
        ("X25519:P-256:P-384", &[KeyShare::X25519])
    };
    TlsOptions::builder()
        .alpn_protocols([AlpnProtocol::HTTP1])
        // TLS 1.2 ciphers only, in Bun's order; the TLS 1.3 suite names
        // must not appear here or BoringSSL reorders the list.
        .cipher_list(concat!(
            "ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:",
            "ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:",
            "ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:",
            "ECDHE-ECDSA-AES128-SHA:ECDHE-RSA-AES128-SHA:",
            "ECDHE-ECDSA-AES256-SHA:ECDHE-RSA-AES256-SHA:",
            "AES128-GCM-SHA256:AES256-GCM-SHA384:AES128-SHA:AES256-SHA"
        ))
        .preserve_tls13_cipher_list(true)
        .curves_list(curves)
        .key_shares(key_shares)
        .sigalgs_list(concat!(
            "ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:rsa_pkcs1_sha256:",
            "ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:",
            "rsa_pss_rsae_sha512:rsa_pkcs1_sha512:ed25519:",
            "ecdsa_secp521r1_sha512:rsa_pkcs1_sha1"
        ))
        .grease_enabled(false)
        .permute_extensions(false)
        .enable_ocsp_stapling(true)
        .enable_signed_cert_timestamps(true)
        .renegotiation(true)
        .psk_dhe_ke(true)
        .session_ticket(variant & 2 == 0)
        .pre_shared_key(false)
        // No extension_permutation: it shuffles extension order away
        // from Bun's.
        .build()
}

/// HTTP client for gated lanes: Bun fingerprint, HTTP/1.1 only.
///
/// # Errors
/// Returns the wreq builder error if the TLS configuration is rejected.
pub fn bun_client() -> Result<wreq::Client, wreq::Error> {
    bun_client_proxy(None)
}

/// Bun-fingerprint client optionally via a loopback
/// `SOCKS5h` front (warp supervisor). The proxy sits below
/// TLS, so the `ClientHello`/JA4 is unchanged.
///
/// # Errors
/// Returns the wreq client-build error.
pub fn bun_client_proxy(socks_port: Option<u16>) -> Result<wreq::Client, wreq::Error> {
    bun_client_proxy_variant(socks_port, 0)
}

/// [`bun_client_proxy`] under a rotation fingerprint
/// variant (see [`bun_tls_options_variant`]). A fresh
/// client per dial also means no TLS session resumption
/// rides a rotated identity (bansos fresh-session leg).
///
/// # Errors
/// Returns the wreq client-build error.
pub fn bun_client_proxy_variant(
    socks_port: Option<u16>,
    variant: i64,
) -> Result<wreq::Client, wreq::Error> {
    let mut builder = wreq::Client::builder()
        .tls_options(bun_tls_options_variant(variant))
        .http1_only()
        .connect_timeout(std::time::Duration::from_secs(10));
    if let Some(port) = socks_port {
        builder = builder.proxy(wreq::Proxy::all(format!("socks5h://127.0.0.1:{port}"))?);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bun_client_builds() {
        // Construction validates the cipher/curve/sigalg strings against
        // BoringSSL; a typo fails here instead of at the Zen gate.
        bun_client().expect("Bun fingerprint client builds");
        // Every rotation variant builds too (masked to 0-3).
        for variant in [0, 1, 2, 3, 5, -1] {
            bun_client_proxy_variant(None, variant)
                .unwrap_or_else(|e| panic!("variant {variant} builds: {e}"));
        }
    }
}
