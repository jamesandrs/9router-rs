//! Upstream providers.
//!
//! Scope is deliberately narrow first: OpenCode Zen (free) and Kilo Code
//! (free), the two lanes this fork exists for. Each provider's request
//! shaping, catalog and error behavior is ported from
//! [9router-go](https://github.com/luqman-v1/9router-go) unit by unit
//! under rust-anything; nothing here is hand-copied behavior without a
//! recorded parity check (see `docs/PORTING.md`).

pub mod fingerprint;
pub mod kilo;
pub mod models;
pub mod zen;

/// Historical public paths, preserved by re-export.
pub use models::sync as models_sync;
pub use zen::catalog as zen_catalog;
pub use zen::executor as zen_executor;
pub use zen::identity as zen_identity;
pub use zen::transform as zen_transform;

use serde::{Deserialize, Serialize};

/// Zen inference base URL: the single source every Zen endpoint
/// derives from (registry `base_url`, executor, catalog).
/// MITM-captured from the real opencode CLI: the
/// `/inference/openai/v1` path serves; `/inference/v1/...` 429s.
pub const ZEN_BASE_URL: &str = "https://opencode.ai/inference/openai/v1";
/// Zen listing base literal; models are at `{base}/models`.
/// Distinct from the inference base above. A macro because
/// `concat!` (used to derive endpoint consts) is literal-only:
/// the literal lives exactly once, here.
#[macro_export]
macro_rules! zen_listing_base_url {
    () => {
        "https://opencode.ai/zen/v1"
    };
}
/// Zen listing base; see [`zen_listing_base_url`].
pub const ZEN_LISTING_BASE_URL: &str = zen_listing_base_url!();
/// Kilo gateway base URL: the single source every Kilo endpoint
/// derives from. Upstream kilocode @`c1579ec`
/// `packages/kilo-gateway/src/api/constants.ts:19,37` defaults to
/// this; the bansos-era `api.kilo.ai/api/gateway/*` surface is
/// legacy/undocumented. A macro because `concat!` (used to
/// derive endpoint consts) is literal-only: the literal lives
/// exactly once, here.
#[macro_export]
macro_rules! kilo_base_url {
    () => {
        "https://ai-gateway.kilo.ai/api/v1"
    };
}
/// Kilo gateway base URL; see [`kilo_base_url`].
pub const KILO_BASE_URL: &str = kilo_base_url!();

/// Join a provider `base_url` with an endpoint path. The one
/// place endpoint URLs are built: never redefine a full URL
/// where a base exists.
#[must_use]
pub fn endpoint(base_url: &str, path: &str) -> String {
    format!("{}/{path}", base_url.trim_end_matches('/'))
}

/// A provider lane this build can route to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderId {
    /// OpenCode Zen free models.
    ZenFree,
    /// Kilo Code free models.
    KiloFree,
}

impl ProviderId {
    /// Every provider in this build, in routing-preference order.
    pub const ALL: [Self; 2] = [Self::ZenFree, Self::KiloFree];

    /// Stable identifier used in config, logs and the API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZenFree => "zen-free",
            Self::KiloFree => "kilo-free",
        }
    }

    /// Human-readable name for the dashboard and CLI.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ZenFree => "OpenCode Zen (free)",
            Self::KiloFree => "Kilo Code (free)",
        }
    }
}

/// Static description of a provider lane: where it lives and what it is.
/// Live catalogs and request shaping arrive with each provider's port unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub id: ProviderId,
    pub name: &'static str,
    /// Base URL chat completions are posted under.
    pub base_url: &'static str,
    /// Whether the lane needs a user API key. Both free lanes do not.
    pub requires_api_key: bool,
}

/// Descriptors for every provider in this build.
#[must_use]
pub fn descriptors() -> Vec<ProviderDescriptor> {
    vec![
        ProviderDescriptor {
            id: ProviderId::ZenFree,
            name: ProviderId::ZenFree.display_name(),
            base_url: ZEN_BASE_URL,
            requires_api_key: false,
        },
        ProviderDescriptor {
            id: ProviderId::KiloFree,
            name: ProviderId::KiloFree.display_name(),
            base_url: KILO_BASE_URL,
            requires_api_key: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_derive_from_base_url_exactly() {
        assert_eq!(
            endpoint(ZEN_BASE_URL, "chat/completions"),
            "https://opencode.ai/inference/openai/v1/chat/completions"
        );
        assert_eq!(
            endpoint(ZEN_LISTING_BASE_URL, "models"),
            "https://opencode.ai/zen/v1/models"
        );
        assert_eq!(
            endpoint(KILO_BASE_URL, "chat/completions"),
            "https://ai-gateway.kilo.ai/api/v1/chat/completions"
        );
        assert_eq!(
            endpoint(KILO_BASE_URL, "models"),
            "https://ai-gateway.kilo.ai/api/v1/models"
        );
        assert_eq!(
            endpoint("https://x.test/v1/", "models"),
            "https://x.test/v1/models"
        );
        let all = descriptors();
        assert_eq!(all[0].base_url, ZEN_BASE_URL);
        assert_eq!(all[1].base_url, KILO_BASE_URL);
    }

    #[test]
    fn free_lanes_need_no_key() {
        let all = descriptors();
        assert_eq!(all.len(), ProviderId::ALL.len());
        assert!(all.iter().all(|d| !d.requires_api_key));
    }
}
