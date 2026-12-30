//! Custom provider nodes + API-key connections (C1):
//! `providers.sqlite3` store, vault-sealed keys, Go/UI CRUD
//! shapes. Model sync/catalog is C2a; chat routing lives in
//! `forward::custom` (C2b).

pub mod builtin;
pub mod oauth;
mod oauth_manage;
mod ops;
mod store;
#[cfg(test)]
mod tests;

pub use store::Store;

use serde_json::{Value, json};

/// One custom provider node row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub node_type: String,
    pub name: String,
    pub prefix: String,
    pub api_type: String,
    pub base_url: String,
    pub url_suffix: String,
    pub url_suffix_generated: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl Node {
    /// Go/UI node shape (`{node: …}` payloads, list rows).
    #[must_use]
    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "type": self.node_type,
            "name": self.name,
            "prefix": self.prefix,
            "apiType": self.api_type,
            "baseUrl": self.base_url,
            "urlSuffix": self.url_suffix,
            "urlSuffixGenerated": self.url_suffix_generated,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

/// One API-key connection row (secret never in this struct:
/// only its masked display + hash live beside the sealed pair
/// in the DB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub id: String,
    pub node_id: String,
    pub name: String,
    pub display_name: String,
    pub priority: i64,
    pub is_active: bool,
    pub default_model: String,
    pub ignore_rate_limit: bool,
    pub allow_private_networking: bool,
    /// Per-connection account id (Cloudflare Workers
    /// AI); empty for every other provider. Not a
    /// secret: it rides the connection view so the
    /// edit form and export/import keep it.
    pub account_id: String,
    pub key_display: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Connection {
    /// Sanitized dashboard row, same field family as the
    /// synthetic lanes (`apiKeyMasked`, never the key).
    #[must_use]
    pub fn view(&self, node: &Node) -> Value {
        let effective = if self.is_active { "active" } else { "disabled" };
        // Built-in rows report the catalog id as provider
        // (UI grouping matches the catalog entry); custom
        // rows keep the node id.
        let provider = builtin::provider_id_for_node(node);
        // Cloudflare: report the effective account base
        // (template substituted), never the raw template.
        let base_url =
            builtin::effective_base_url(node, self).unwrap_or_else(|_| node.base_url.clone());
        let mut row = json!({
            "id": self.id,
            "provider": provider,
            "authType": "apikey",
            "isActive": i64::from(self.is_active),
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "name": self.name,
            "priority": self.priority,
            "ignoreRateLimit": self.ignore_rate_limit,
            "allowPrivateNetworking": self.allow_private_networking,
            "providerSpecificData": {
                "baseUrl": base_url,
                "prefix": node.prefix,
                "apiType": node.api_type,
                "nodeName": node.name,
            },
            "expiryStatus": "unknown",
            "mediaEnabled": true,
            "isMediaActive": true,
            "isEffectivelyActive": self.is_active,
            "statusVariant": if self.is_active { "success" } else { "default" },
            "effectiveStatus": effective,
        });
        if !self.key_display.is_empty() {
            row["apiKeyMasked"] = json!(self.key_display);
        }
        if !self.display_name.is_empty() {
            row["displayName"] = json!(self.display_name);
        }
        if !self.default_model.is_empty() {
            row["defaultModel"] = json!(self.default_model);
        }
        if !self.account_id.is_empty() {
            row["providerSpecificData"]["accountId"] = json!(self.account_id);
        }
        row
    }
}

/// CRUD failure with its HTTP status + exact JSON body.
#[derive(Debug)]
pub struct OpError {
    pub status: u16,
    pub body: Value,
}

impl OpError {
    pub(crate) fn message(status: u16, message: &str) -> Self {
        Self {
            status,
            body: json!({ "error": { "message": message } }),
        }
    }

    pub(crate) fn coded(status: u16, message: &str, code: &str) -> Self {
        Self {
            status,
            body: json!({ "error": message, "code": code }),
        }
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.body)
    }
}

/// Shared base-url SSRF guard (node create/update, connection
/// create, validate probes): cloud-metadata always blocked;
/// private/loopback only with the explicit per-connection
/// opt-in AND dashboard auth on (plan decision 5).
///
/// # Errors
/// Named refusal message for the caller to surface verbatim.
pub fn check_base_url(base_url: &str, allow_private: bool, auth_on: bool) -> Result<(), String> {
    let Some(host) = crate::dashboard::stub::http_url_host(base_url) else {
        return Err("Invalid URL format".to_string());
    };
    if crate::dashboard::stub::is_cloud_metadata_host(&host) {
        return Err("URL not allowed".to_string());
    }
    if crate::dashboard::stub::is_private_host(&host) && !(allow_private && auth_on) {
        return Err(
            "URL not allowed: private/loopback base URLs need allowPrivateNetworking \
             with dashboard login on"
                .to_string(),
        );
    }
    Ok(())
}

/// DNS-rebinding recheck for a base URL that already passed
/// [`check_base_url`]: every resolved address must clear the
/// same metadata/private rule (private only with the
/// per-connection opt-in AND dashboard auth on). IP-literal
/// hosts were judged statically and skip resolution.
/// (TOCTOU between resolve and dial remains; the static
/// guard plus this check is the documented bound.)
///
/// # Errors
/// `URL not allowed` for a blocked answer, or the named DNS
/// failure for the caller to surface verbatim.
pub async fn check_base_url_dns(
    base_url: &str,
    allow_private: bool,
    auth_on: bool,
) -> Result<(), String> {
    let Some(host) = crate::dashboard::stub::http_url_host(base_url) else {
        return Err("Invalid URL format".to_string());
    };
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Ok(());
    }
    let addresses = tokio::net::lookup_host((host.as_str(), 443))
        .await
        .map_err(|_| "DNS lookup failed - check the URL".to_string())?;
    let ips: Vec<String> = addresses.map(|a| a.ip().to_string()).collect();
    dns_answers_allowed(base_url, &host, &ips, allow_private, auth_on)
}

/// Built-in registry host over https (`TokenHarbor` /
/// Gemini default node, not operator-repointed): the
/// vendor domain is trusted, and device fake-IP DNS
/// (Clash/sing-box 198.18/15, CGNAT 100.64/10 answers)
/// otherwise trips the private-answer guard with a bare
/// `URL not allowed` on all/free sync (Harry
/// 2026-12-30). Metadata answers stay blocked; a
/// repointed node (any other host, or http) keeps the
/// full SSRF answer check.
pub(crate) fn builtin_registry_host(base_url: &str, host: &str) -> bool {
    base_url.starts_with("https://")
        && builtin::BUILTINS
            .iter()
            .any(|row| crate::dashboard::stub::http_url_host(row.base_url).as_deref() == Some(host))
}

fn dns_answers_allowed(
    base_url: &str,
    host: &str,
    ips: &[String],
    allow_private: bool,
    auth_on: bool,
) -> Result<(), String> {
    let trusted = builtin_registry_host(base_url, host);
    for ip in ips {
        if crate::dashboard::stub::is_cloud_metadata_host(ip)
            || (!trusted
                && crate::dashboard::stub::is_private_host(ip)
                && !(allow_private && auth_on))
        {
            return Err(format!(
                "URL not allowed: {host} resolves to a blocked address"
            ));
        }
    }
    Ok(())
}

/// Mask keeping first 6 / last 4 runes (dashboard sanitizer
/// shape); short keys are just `***`.
#[must_use]
pub fn mask_key(secret: &str) -> String {
    let runes: Vec<char> = secret.chars().collect();
    if runes.len() <= 12 {
        return "***".to_string();
    }
    let prefix: String = runes[..6].iter().collect();
    let suffix: String = runes[runes.len() - 4..].iter().collect();
    format!("{prefix}{}{suffix}", "•".repeat(runes.len() - 10))
}

/// `doctor` counts line; counts only, never secrets.
#[must_use]
pub fn doctor_line(data_dir: &std::path::Path) -> String {
    let path = Store::db_path(data_dir);
    if !path.exists() {
        return "custom providers: none".to_string();
    }
    match Store::open(data_dir, router_core::vault::Vault::disabled()) {
        Ok(store) => match store.counts() {
            Ok((nodes, connections, active)) => format!(
                "custom providers: {nodes} node(s), {connections} connection(s), {active} active"
            ),
            Err(error) => format!("custom providers: ERROR {error}"),
        },
        Err(error) => format!("custom providers: ERROR {error}"),
    }
}
