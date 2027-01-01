//! WARP device registration + MASQUE enrollment (W0 spike).
//!
//! Own Rust port of the registration shape in the MIT
//! `imYangliu/usque-rs` L4 subset (see NOTICE). The bootstrap
//! POST carries the legacy `tunnel_type=wireguard` label with
//! a dummy random key (Harry ruling 2026-12-28: string OK);
//! no `WireGuard` transport or code ever runs. The PATCH then
//! enrolls an ECDSA P-256 key as `tunnel_type=masque`.
//! Credentials are stored mode 0600 and never logged.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use base64::Engine as _;
use btls::ec::{EcGroup, EcKey};
use btls::nid::Nid;
use btls::pkey::PKey;
use btls::rand::rand_bytes;
use serde::{Deserialize, Serialize};

/// Registration constants are config data, not code truth:
/// the unofficial API drifts (host/version moved before).
/// W2 supervisor must keep them overridable.
pub struct ApiConstants {
    pub base_url: &'static str,
    pub version: &'static str,
    pub user_agent: &'static str,
    pub client_version: &'static str,
}

pub const API: ApiConstants = ApiConstants {
    base_url: "https://api.cloudflareclient.com",
    version: "v0a4471",
    user_agent: "WARP for Android",
    client_version: "a-6.35-4471",
};

/// Persisted spike credentials. Secret fields must never be
/// printed; `Debug` is deliberately not derived.
#[derive(Serialize, Deserialize)]
pub struct Credentials {
    pub device_id: String,
    pub access_token: String,
    /// Base64 SEC1 P-256 private key DER.
    pub private_key: String,
    /// Endpoint public key PEM (mTLS SPKI pin).
    pub endpoint_pub_key: String,
    pub endpoint_v4: String,
    pub endpoint_v6: String,
    pub interface_v4: String,
    pub interface_v6: String,
}

impl Credentials {
    /// Endpoint candidates: enrolled v4 + enrolled v6
    /// only. Appending the known H2 anycast made H3
    /// scans dial a non-enrolled endpoint whose cert
    /// fails the per-enrollment SPKI pin
    /// (`CERTIFICATE_VERIFY_FAILED` in device logs,
    /// probe a5f83cd) — references reconnect the
    /// enrolled endpoint, never scan anycast.
    pub fn endpoint_candidates(&self) -> Vec<std::net::SocketAddr> {
        let mut out = Vec::new();
        if let Ok(addr) = self.endpoint() {
            out.push(addr);
        }
        if let Ok(ip) = self
            .endpoint_v6
            .trim_matches(['[', ']'])
            .parse::<std::net::Ipv6Addr>()
        {
            out.push(std::net::SocketAddr::from((ip, 443)));
        }
        out
    }

    pub fn endpoint(&self) -> anyhow::Result<std::net::SocketAddr> {
        let ip: Ipv4Addr = self
            .endpoint_v4
            .parse()
            .context("invalid stored endpoint_v4")?;
        ensure!(!ip.is_unspecified() && !ip.is_multicast(), "bad endpoint");
        Ok(std::net::SocketAddr::from((ip, 443)))
    }

    fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_vec_pretty(self)?;
        write_private(path, &body)
    }

    fn load(path: &Path) -> anyhow::Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).context("invalid warp spike credentials file")?,
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

/// Write `body` to `path` atomically with mode 0600 (unix).
/// The temp name is unique per process + call: a fixed
/// `state.tmp` let a CLI process and the server truncate
/// each other's in-flight write before rename.
pub fn write_private(path: &Path, body: &[u8]) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp: PathBuf = path.with_extension(format!("tmp-{}-{seq}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(body)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Serialize)]
struct Registration {
    key: String,
    install_id: String,
    fcm_token: String,
    tos: String,
    model: String,
    serial_number: String,
    os_version: String,
    key_type: String,
    tunnel_type: String,
    locale: String,
}

#[derive(Serialize)]
struct DeviceUpdate {
    key: String,
    key_type: String,
    tunnel_type: String,
}

#[derive(Deserialize)]
struct Registered {
    id: String,
    token: String,
}

#[derive(Deserialize)]
struct AccountData {
    id: String,
    config: WarpConfig,
}

#[derive(Deserialize)]
struct WarpConfig {
    peers: Vec<Peer>,
    interface: Interface,
}

#[derive(Deserialize)]
struct Peer {
    public_key: String,
    endpoint: Endpoint,
}

#[derive(Deserialize)]
struct Endpoint {
    v4: String,
    v6: String,
}

#[derive(Deserialize)]
struct Interface {
    addresses: Addresses,
}

#[derive(Deserialize)]
struct Addresses {
    v4: String,
    v6: String,
}

/// UTC `YYYY-MM-DDTHH:MM:SS.mmm+00:00` without a date crate.
fn tos_timestamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let secs = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
    let millis = now.subsec_millis();
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (hour, minute, second) = (day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}+00:00")
}

fn random_hex(bytes: usize) -> anyhow::Result<String> {
    let mut buf = vec![0u8; bytes];
    rand_bytes(&mut buf)?;
    Ok(buf.iter().fold(String::new(), |mut acc, byte| {
        use std::fmt::Write as _;
        let _ = write!(acc, "{byte:02x}");
        acc
    }))
}

/// Trust store for plain HTTPS (registration/enroll, probe
/// legs): bundled Mozilla roots plus system default paths.
/// Android/Termux `OpenSSL` default paths are empty, so a
/// default-paths-only store fails every verification there
/// (device `CERTIFICATE_VERIFY_FAILED`, 2026-12-28); wreq's
/// own default client already bundles these roots, but an
/// explicit store overrides it. Default paths stay honored
/// (`SSL_CERT_FILE/DIR`) for sandboxed VMs behind a TLS egress
/// proxy, and if they error the bundled roots alone are used.
/// The MASQUE endpoint itself is SPKI-pinned (tls.rs) and
/// never consults this store.
pub(crate) fn trust_store() -> anyhow::Result<wreq::tls::trust::CertStore> {
    let bundled = || {
        wreq::tls::trust::CertStore::builder()
            .add_der_certs(webpki_root_certs::TLS_SERVER_ROOT_CERTS)
    };
    match bundled().set_default_paths().build() {
        Ok(store) => Ok(store),
        Err(_) => Ok(bundled().build()?),
    }
}

fn api_client() -> anyhow::Result<wreq::Client> {
    let store = trust_store()?;
    Ok(wreq::Client::builder()
        .tls_cert_store(store)
        .http1_only()
        .timeout(Duration::from_secs(12))
        .connect_timeout(Duration::from_secs(5))
        .redirect(wreq::redirect::Policy::none())
        .build()?)
}

/// Registration-API rate limit (persisted cooldown key).
pub const REGISTRATION_RATE_LIMITED: &str = "warp registration rate limited";

async fn check<T: serde::de::DeserializeOwned>(response: wreq::Response) -> anyhow::Result<T> {
    let status = response.status();
    if status.as_u16() == 429 {
        bail!("{REGISTRATION_RATE_LIMITED} (HTTP 429)");
    }
    if !status.is_success() {
        // Error bodies can echo device data; never print them.
        bail!("WARP API returned {status}");
    }
    response
        .json::<T>()
        .await
        .map_err(|_| anyhow::anyhow!("invalid WARP API response"))
}

fn strip_port(value: &str) -> String {
    if let Ok(addr) = value.parse::<std::net::SocketAddr>() {
        return addr.ip().to_string();
    }
    value.to_string()
}

/// Load stored credentials, or register + enroll a fresh
/// device and persist it mode 0600. Returns credentials and
/// whether they were newly registered.
pub async fn load_or_register(path: &Path) -> anyhow::Result<(Credentials, bool)> {
    load_or_register_cooldown(path, None, 15).await
}

/// Like [`load_or_register`], but a registration-API 429
/// persists a cooldown (`cooldown_path`, unix expiry) and
/// fresh registrations fail closed until it lapses.
/// Existing credentials always load (cooldown only gates
/// new registrations, never the live tunnel).
pub async fn load_or_register_cooldown(
    path: &Path,
    cooldown_path: Option<&Path>,
    cooldown_minutes: i64,
) -> anyhow::Result<(Credentials, bool)> {
    if let Some(credentials) = Credentials::load(path)? {
        return Ok((credentials, false));
    }
    if let Some(cooldown) = cooldown_path
        && let Some(until) = read_cooldown(cooldown)
        && until > now_unix()
    {
        bail!("{REGISTRATION_RATE_LIMITED}: cooldown until unix {until} (fail-closed)");
    }
    match register_fresh(path).await {
        Ok(pair) => Ok(pair),
        Err(error) => {
            if error.to_string().contains(REGISTRATION_RATE_LIMITED)
                && let Some(cooldown) = cooldown_path
            {
                let until = now_unix() + cooldown_minutes.max(1) * 60;
                let _ = write_private(cooldown, format!("{{\"untilUnix\":{until}}}").as_bytes());
            }
            Err(error)
        }
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn read_cooldown(path: &Path) -> Option<i64> {
    let bytes = std::fs::read(path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value.get("untilUnix")?.as_i64()
}

/// Persisted registration cooldown expiry, if any.
pub fn cooldown_until(path: &Path) -> Option<i64> {
    read_cooldown(path).filter(|until| *until > now_unix())
}

async fn register_fresh(path: &Path) -> anyhow::Result<(Credentials, bool)> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
    let ec_key = EcKey::generate(&group)?;
    let private_der = ec_key.private_key_to_der()?;
    let public_der = PKey::from_ec_key(ec_key)?.public_key_to_der()?;

    let client = api_client()?;
    let endpoint = format!("{}/{}/reg", API.base_url, API.version);
    let mut dummy = [0u8; 32];
    rand_bytes(&mut dummy)?;
    let registration = Registration {
        key: base64::engine::general_purpose::STANDARD.encode(dummy),
        install_id: String::new(),
        fcm_token: String::new(),
        tos: tos_timestamp(),
        model: "PC".to_string(),
        serial_number: random_hex(8)?,
        os_version: String::new(),
        key_type: "curve25519".to_string(),
        // Bootstrap label only; PATCH switches to MASQUE and
        // no `WireGuard` transport exists in this binary.
        tunnel_type: "wireguard".to_string(),
        locale: "en_US".to_string(),
    };
    let registered: Registered = check(
        client
            .post(&endpoint)
            .header("User-Agent", API.user_agent)
            .header("CF-Client-Version", API.client_version)
            .header("Content-Type", "application/json; charset=UTF-8")
            .json(&registration)
            .send()
            .await
            .context("registration request failed")?,
    )
    .await?;

    let update = DeviceUpdate {
        key: base64::engine::general_purpose::STANDARD.encode(&public_der),
        key_type: "secp256r1".to_string(),
        tunnel_type: "masque".to_string(),
    };
    let account: AccountData = check(
        client
            .patch(format!("{endpoint}/{}", registered.id))
            .bearer_auth(&registered.token)
            .header("User-Agent", API.user_agent)
            .header("CF-Client-Version", API.client_version)
            .header("Content-Type", "application/json; charset=UTF-8")
            .json(&update)
            .send()
            .await
            .context("enrollment request failed")?,
    )
    .await?;
    ensure!(account.id == registered.id, "enrollment device mismatch");
    let peer = account
        .config
        .peers
        .into_iter()
        .next()
        .context("enrollment returned no peers")?;
    let credentials = Credentials {
        device_id: registered.id,
        access_token: registered.token,
        private_key: base64::engine::general_purpose::STANDARD.encode(&private_der),
        endpoint_pub_key: peer.public_key,
        endpoint_v4: strip_port(&peer.endpoint.v4),
        endpoint_v6: strip_port(&peer.endpoint.v6),
        interface_v4: account.config.interface.addresses.v4,
        interface_v6: account.config.interface.addresses.v6,
    };
    credentials.endpoint()?;
    credentials.save(path)?;
    Ok((credentials, true))
}

#[cfg(test)]
mod tests {
    use super::{tos_timestamp, trust_store};

    #[test]
    fn trust_store_builds_with_bundled_roots() {
        // Regression: default-paths-only store is empty on
        // Android/Termux; bundled roots must always build.
        assert!(webpki_root_certs::TLS_SERVER_ROOT_CERTS.len() > 100);
        trust_store().unwrap();
    }

    #[test]
    fn tos_timestamp_shape() {
        let stamp = tos_timestamp();
        assert_eq!(stamp.len(), 29, "{stamp}");
        assert!(stamp.ends_with("+00:00"));
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[10..11], "T");
    }
}
