use std::io::Read as _;

use super::{MAX_PASSWORD_LEN, MIN_PASSWORD_LEN};

pub(super) fn random_bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

// ---------- password hashing (Argon2id, OWASP params) ----------

fn argon2() -> argon2::Argon2<'static> {
    // OWASP cheat-sheet first choice: m=19MiB, t=2, p=1.
    let params =
        argon2::Params::new(19_456, 2, 1, Some(32)).expect("OWASP params are valid Argon2 params");
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
}

/// Hash a password to a PHC string. CPU/memory heavy:
/// callers run it on a blocking thread under the verify
/// semaphore.
///
/// # Errors
/// When Argon2id hashing fails (invalid parameters or salt, or the
/// memory-hard allocation cannot be satisfied); the message is the
/// argon2 error, and no hash is produced.
pub fn hash_password(password: &str) -> Result<String, String> {
    use argon2::PasswordHasher as _;
    argon2()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|e| e.to_string())
}

/// Verify against a stored PHC string (params ride in the
/// string, so future param bumps keep old hashes valid).
#[must_use]
pub fn verify_password(password: &str, phc: &str) -> bool {
    use argon2::PasswordVerifier as _;
    let Ok(parsed) = argon2::password_hash::phc::PasswordHash::new(phc) else {
        return false;
    };
    argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Timing equalizer for the no-hash path: verify against a
/// dummy hash minted once with the same params, so login
/// latency does not reveal whether a password is set.
pub fn verify_dummy(password: &str) {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let dummy =
        DUMMY.get_or_init(|| hash_password("dummy-password-for-timing-only").unwrap_or_default());
    let _ = verify_password(password, dummy);
}

/// Password shape validation shared by setup/change/login
/// rotation. Returns the Go-shaped message.
///
/// # Errors
/// With Go's exact message when the password is empty, shorter than
/// the 8-character minimum, or longer than the accepted maximum;
/// length is measured in bytes, as in Go.
pub fn validate_new_password(password: &str) -> Result<(), String> {
    if password.is_empty() {
        return Err("newPassword is required".to_string());
    }
    if password.len() < MIN_PASSWORD_LEN {
        return Err("Password must be at least 8 characters".to_string());
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err("Password is too long".to_string());
    }
    Ok(())
}
