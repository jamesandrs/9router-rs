//! Built-in API-key providers: registry rows that
//! materialize as internal openai-compatible nodes on
//! first connection create, so connection CRUD, vault
//! sealing, model sync, catalog, chat routing, cooldown
//! and export all reuse the custom-node machinery
//! unchanged. The node prefix is the catalog id
//! (reserved prefixes a user node can never claim); the
//! node id keeps the custom shape
//! (`openai-compatible-chat-<id>`) so model-sync
//! cache/settings keys stay in the node-id family. An
//! operator may repoint a node's `base_url`
//! (proxy/mirror) through the node update route —
//! except Cloudflare, whose base is a locked template
//! (below); prefix and type are always locked.
//! Deleting the node is the reset path: the next
//! connection create re-seeds it from this registry.
//!
//! Surfaces are the providers' official
//! OpenAI-compatible ones:
//! - Google Gemini API:
//!   `https://generativelanguage.googleapis.com/v1beta/openai`,
//!   Bearer Gemini API key. The native
//!   `generateContent` surface is a named remainder.
//! - `TokenHarbor`: `https://tokenharbor.ai/v1`, Bearer
//!   `thk_live_…` key; `:free` model ids ride the free
//!   allowance. Its Anthropic-compatible surface is a
//!   named remainder: chat here is OpenAI-shaped.
//! - Cloudflare Workers AI (`cf`): account-scoped
//!   `https://api.cloudflare.com/client/v4/accounts/{accountId}/ai/v1`,
//!   Bearer API token (Workers AI permissions). The
//!   account id is per-connection (stored on the
//!   connection row, never in the shared node), the
//!   template host/path are exact and locked, and
//!   model sync reads the official
//!   `…/ai/models/search` listing (the OpenAI-compat
//!   `/v1/models` answers 405), bounded-paginated and
//!   intersected with a curated free-allocation
//!   allowlist (`router_providers::models_sync`).
//!   Published ids are `cf/@cf/<vendor>/<model>`.
//! - GLM Coding Plan (`glm`, Z.ai): the plan's
//!   dedicated OpenAI-compatible coding endpoint
//!   `https://api.z.ai/api/coding/paas/v4` with a
//!   Coding Plan key (pay-as-you-go keys and the
//!   general `api/paas/v4` endpoint are a different
//!   product). Static fallback is exactly the three
//!   plan-callable models; a live listing, when it
//!   answers, is intersected with that set. Z.ai
//!   limits the plan to officially supported tools —
//!   the catalog notice says so; no `ZCode` Start Plan
//!   impersonation is implemented.
//! - Ollama Cloud (`ollama`): `https://ollama.com/v1`,
//!   Bearer Ollama API key, live `/models` sync.
//!   Model ids keep their colon tags
//!   (`ollama/qwen3:32b`); the direct-cloud ids carry
//!   no `:cloud` suffix (that spelling is for a local
//!   Ollama server).
//! - `OVHcloud` AI (`ovh`): optional-API-key
//!   OpenAI-compatible free lane (anonymous without a
//!   key; a sealed key rides Bearer and joins the
//!   intra-provider failover walk; bansos-router
//!   `src/upstreams/ovh.ts` evidence only), locked to
//!   exactly `https://oai.endpoints.kepler.ai.cloud.ovh.net/v1`,
//!   dialed direct only — never Warp, never a relay or
//!   repointed base. Seeded 17-model catalogue with
//!   caps; live `GET /models` replaces it, non-chat
//!   rows filtered, seeded caps win for known ids
//!   (live context wins), unknown chat rows need a
//!   declared context. No quota API: bare rate-limit
//!   note only, 429 parks the connection for
//!   `Retry-After` (custom walk cooldown).
//! - Ollama Local (`ollama-local`): keyless, locked to
//!   exactly `http://127.0.0.1:11434/v1` on this
//!   machine. Creating a connection needs the explicit
//!   per-connection `allowPrivateNetworking` opt-in AND
//!   dashboard login on (the shared SSRF guard, not a
//!   weakening of it); no LAN/remote host, custom port,
//!   or repointed base is accepted in v1. Published
//!   ids are `ollama-local/<name>:<tag>`, paid=false.
//!
//! No listing here is public, so no catalog entry
//! advertises a suggested-models fetcher; the model
//! list comes from the connection-key sync (or the
//! GLM static fallback before first sync).

/// One built-in provider registry row (API-key, or
/// the keyless-local Ollama row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    /// Catalog id, model prefix and connection
    /// `provider` spelling (UI/Go slug).
    pub id: &'static str,
    /// Display name (catalog + seeded node name).
    pub name: &'static str,
    /// OpenAI-compatible base URL (Cloudflare: the
    /// locked `{accountId}` template); every endpoint
    /// derives from the effective base via
    /// `router_providers::endpoint`.
    pub base_url: &'static str,
    /// Provider website (catalog link).
    pub website: &'static str,
    /// API-key signup page (catalog notice).
    pub signup_url: &'static str,
    /// Catalog accent color.
    pub color: &'static str,
    /// Catalog icon name.
    pub icon: &'static str,
    /// Catalog notice text (free allowance, plan
    /// limits); empty = signup link only.
    pub notice: &'static str,
    /// Static fallback model ids (bare upstream),
    /// served before first successful sync and used
    /// to intersect any live listing. Empty = none.
    pub static_models: &'static [&'static str],
    /// Catalog category (`apikey`, or `free` for the
    /// keyless-local row — still a connectable row,
    /// never `noAuth`).
    pub category: &'static str,
    /// Keyless loopback row (Ollama Local only): no
    /// API key, locked exact base, private-networking
    /// opt-in + dashboard login required to connect.
    pub keyless_local: bool,
    /// Optional-API-key remote row (`OVHcloud` AI
    /// only): anonymous without a key, sealed Bearer
    /// key when set, locked exact public base, direct
    /// dial only (never Warp/relay), category `free`
    /// with a connect step (no `noAuth` flag — the
    /// connection card is how the lane is enabled).
    pub optional_api_key: bool,
}

/// Cloudflare's locked base template: the only
/// `base_url` a `cf` node may hold.
pub const CLOUDFLARE_BASE_TEMPLATE: &str =
    "https://api.cloudflare.com/client/v4/accounts/{accountId}/ai/v1";

/// Ollama Local's locked base: the only `base_url` an
/// `ollama-local` node may hold (loopback, fixed port).
pub const OLLAMA_LOCAL_BASE: &str = "http://127.0.0.1:11434/v1";

/// `OVHcloud` AI's locked base: the only `base_url` an
/// `ovh` node may hold (direct lane; a
/// repointed base would be a relay).
pub const OVH_BASE_URL: &str = "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1";

/// Named refusal for a repointed/tampered OVH node.
pub const OVH_LOCKED: &str =
    "OVHcloud AI base URL is locked to https://oai.endpoints.kepler.ai.cloud.ovh.net/v1";

/// Named refusal for a repointed/tampered Ollama Local
/// node (mirrors the Cloudflare locked-base refusal).
pub const OLLAMA_LOCAL_LOCKED: &str =
    "Ollama Local base URL is locked to http://127.0.0.1:11434/v1";

/// Every built-in API-key provider this build routes.
pub const BUILTINS: [Builtin; 10] = [
    Builtin {
        id: "gemini",
        name: "Google Gemini API",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        website: "https://ai.google.dev/gemini-api",
        signup_url: "https://aistudio.google.com/apikey",
        color: "#4285F4",
        icon: "sparkles",
        notice: "",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "tokenharbor",
        name: "TokenHarbor",
        base_url: "https://tokenharbor.ai/v1",
        website: "https://tokenharbor.ai",
        signup_url: "https://tokenharbor.ai/dashboard/api-keys",
        color: "#0EA5A4",
        icon: "anchor",
        notice: "",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "cf",
        name: "Cloudflare Workers AI",
        base_url: CLOUDFLARE_BASE_TEMPLATE,
        website: "https://developers.cloudflare.com/workers-ai/",
        signup_url: "https://dash.cloudflare.com/profile/api-tokens",
        color: "#F38020",
        icon: "cloud",
        notice: "Free allocation: 10,000 Neurons/day per account, \
                 resetting 00:00 UTC; usage beyond it bills per \
                 Neuron. Needs your Cloudflare Account ID plus an \
                 API token with Workers AI permissions. Only a \
                 curated set of text models is listed.",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "glm",
        name: "GLM Coding Plan",
        base_url: "https://api.z.ai/api/coding/paas/v4",
        website: "https://docs.z.ai/devpack/overview",
        signup_url: "https://z.ai/subscribe",
        color: "#3859FF",
        icon: "psychology",
        notice: "GLM Coding Plan key only (a pay-as-you-go Z.ai key \
                 does not work on the coding endpoint). Z.ai limits \
                 the plan to officially supported tools and \
                 products; using it through other tools may violate \
                 the plan terms and risk rate limits or account \
                 action. Callable models: glm-5.4, glm-5.3, \
                 glm-5.3-flash.",
        static_models: &["glm-5.4", "glm-5.3", "glm-5.3-flash"],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "ollama",
        name: "Ollama Cloud",
        base_url: "https://ollama.com/v1",
        website: "https://ollama.com",
        signup_url: "https://ollama.com/settings/keys",
        color: "#111827",
        icon: "pets",
        notice: "Ollama Cloud with your own API key; usage counts \
                 against your Ollama plan. Model ids keep their \
                 colon tags (for example ollama/qwen3:32b).",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "ollama-local",
        name: "Ollama Local",
        base_url: OLLAMA_LOCAL_BASE,
        website: "https://ollama.com",
        signup_url: "https://ollama.com/download",
        color: "#374151",
        icon: "pets",
        notice: "Ollama on this machine only, locked to \
                 http://127.0.0.1:11434/v1. No API key. Connecting \
                 requires dashboard login on and ticking the \
                 private-networking opt-in for the connection; \
                 LAN/remote hosts and custom ports are not \
                 supported. Model ids keep their colon tags \
                 (for example ollama-local/qwen3:32b).",
        static_models: &[],
        category: "free",
        keyless_local: true,
        optional_api_key: false,
    },
    Builtin {
        id: "ovh",
        name: "OVHcloud AI",
        base_url: OVH_BASE_URL,
        website: "https://www.ovhcloud.com",
        signup_url: "https://www.ovhcloud.com",
        color: "#2563EB",
        icon: "cloud",
        notice: "Free lane with an optional API key: add a key \
                 for Bearer auth and key failover, or leave it blank \
                 to connect anonymous with no account. Models publish \
                 as ovh/<id>. No quota API is exposed; the upstream \
                 rate limit is the only limit and a 429 parks this \
                 connection for its Retry-After. Dialed direct only, \
                 never through Warp or a relay.",
        static_models: &[],
        category: "free",
        keyless_local: false,
        optional_api_key: true,
    },
    Builtin {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        website: "https://platform.openai.com",
        signup_url: "https://platform.openai.com/api-keys",
        color: "#10A37F",
        icon: "smart_toy",
        notice: "",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "anthropic",
        name: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        website: "https://www.anthropic.com",
        signup_url: "https://console.anthropic.com/settings/keys",
        color: "#D97757",
        icon: "psychology",
        notice: "Anthropic API key via its OpenAI-compatible surface.",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
    Builtin {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        website: "https://openrouter.ai",
        signup_url: "https://openrouter.ai/settings/keys",
        color: "#6467F2",
        icon: "route",
        notice: "",
        static_models: &[],
        category: "apikey",
        keyless_local: false,
        optional_api_key: false,
    },
];

impl Builtin {
    /// Internal node id for this provider (custom-node
    /// id family; also its model-sync cache key).
    #[must_use]
    pub fn node_id(&self) -> String {
        format!("openai-compatible-chat-{}", self.id)
    }

    /// Models-listing URL derived from the base
    /// (Cloudflare: the search listing of the
    /// effective account base).
    #[must_use]
    pub fn models_url(&self) -> String {
        router_providers::endpoint(self.base_url, "models")
    }

    /// Whether connections need a per-connection
    /// account id (Cloudflare only).
    #[must_use]
    pub const fn needs_account_id(&self) -> bool {
        matches!(self.id.as_bytes(), b"cf")
    }

    /// Locked base a node for this row must hold
    /// exactly (Cloudflare template, Ollama Local
    /// loopback), or `None` when the operator may
    /// repoint the node (proxy/mirror).
    #[must_use]
    pub const fn locked_base_url(&self) -> Option<&'static str> {
        if self.needs_account_id() {
            Some(CLOUDFLARE_BASE_TEMPLATE)
        } else if self.keyless_local {
            Some(OLLAMA_LOCAL_BASE)
        } else if self.optional_api_key {
            Some(OVH_BASE_URL)
        } else {
            None
        }
    }

    /// No credential of any kind (Ollama Local only):
    /// a sent key is ignored, never sealed, and the
    /// connection is active without one. `OVHcloud`
    /// is not keyless — its key is optional.
    #[must_use]
    pub const fn keyless(&self) -> bool {
        self.keyless_local
    }

    /// Whether this row carries a seeded static
    /// catalogue (GLM plan models, `OVHcloud` 17).
    #[must_use]
    pub const fn has_static_models(&self) -> bool {
        !self.static_models.is_empty() || self.optional_api_key
    }

    /// Named locked-base refusal for this row.
    #[must_use]
    pub const fn locked_base_message(&self) -> &'static str {
        if self.keyless_local {
            OLLAMA_LOCAL_LOCKED
        } else if self.optional_api_key {
            OVH_LOCKED
        } else {
            "Cloudflare Workers AI base URL is locked to api.cloudflare.com"
        }
    }
}

/// Resolve a connection/validate `provider` spelling to
/// a built-in row: the catalog id, plus the spellings
/// the dashboard/registry already use (`google`,
/// `cloudflare-ai`, `ollama-cloud`, `zai`).
#[must_use]
pub fn builtin(spelling: &str) -> Option<Builtin> {
    let spelling = spelling.trim().to_ascii_lowercase();
    BUILTINS.into_iter().find(|row| {
        row.id == spelling
            || matches!(
                (row.id, spelling.as_str()),
                ("gemini", "google")
                    | ("cf", "cloudflare-ai" | "cloudflare")
                    | ("glm", "zai" | "z-ai")
                    | ("ollama", "ollama-cloud")
                    | ("anthropic", "claude-api")
                    | ("openrouter", "or")
                    | ("ovh", "ovhcloud")
            )
    })
}

/// The built-in row a node materializes, when it is one:
/// node id and prefix must both match the registry, so
/// a user node that grabbed the url suffix (different
/// prefix) is never mistaken for the built-in.
#[must_use]
pub fn row_for_node(node: &super::Node) -> Option<Builtin> {
    BUILTINS
        .into_iter()
        .find(|row| row.id == node.prefix && row.node_id() == node.id)
}

/// Public provider identity for a node in dashboard
/// envelopes: a built-in materialized node reports its
/// catalog id — the same identity before seeding, in
/// connection rows, and in the catalog — never the
/// internal node id (`openai-compatible-chat-<id>`),
/// which is only a model-sync cache/settings key. A
/// user custom node keeps its node id, its public
/// identity everywhere.
#[must_use]
pub fn provider_id_for_node(node: &super::Node) -> &str {
    row_for_node(node).map_or(node.id.as_str(), |row| row.id)
}

/// Normalize one listed model id for a built-in prefix.
/// Google's OpenAI-compat listing spells ids
/// `models/gemini-…`; the chat surface takes the bare
/// `gemini-…` id, so the resource prefix strips here.
/// Cloudflare `@cf/…`, GLM and Ollama colon ids pass
/// through byte-exact (slash routing strips only the
/// first `cf/` / `ollama/` segment).
#[must_use]
pub fn normalize_model_id(prefix: &str, id: &str) -> String {
    if prefix == "gemini" {
        id.strip_prefix("models/").unwrap_or(id).to_string()
    } else {
        id.to_string()
    }
}

/// A Cloudflare account id safe to splice into the
/// locked template: bounded ASCII word characters
/// only, so it can never move the host or path.
#[must_use]
pub fn valid_account_id(account_id: &str) -> bool {
    (8..=64).contains(&account_id.len())
        && account_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Effective base URL for one connection: the node's
/// base, except Cloudflare where the locked template
/// must hold exactly and the connection's account id
/// substitutes in, and Ollama Local where the exact
/// loopback base must hold. A repointed/tampered
/// locked node or a missing/invalid account id is a
/// named refusal, never a dial to an operator-chosen
/// host with the Cloudflare token (or, keyless, to a
/// LAN/remote Ollama the operator never opted into).
///
/// # Errors
/// Named refusal for the caller to surface verbatim.
pub fn effective_base_url(
    node: &super::Node,
    connection: &super::Connection,
) -> Result<String, String> {
    match row_for_node(node) {
        Some(row) if row.needs_account_id() => {
            if node.base_url != CLOUDFLARE_BASE_TEMPLATE {
                return Err(row.locked_base_message().to_string());
            }
            cloudflare_base_url(&connection.account_id)
        }
        Some(row) if row.keyless_local => {
            if node.base_url != OLLAMA_LOCAL_BASE {
                return Err(row.locked_base_message().to_string());
            }
            Ok(OLLAMA_LOCAL_BASE.to_string())
        }
        Some(row) if row.optional_api_key => {
            if node.base_url != OVH_BASE_URL {
                return Err(row.locked_base_message().to_string());
            }
            Ok(OVH_BASE_URL.to_string())
        }
        _ => Ok(node.base_url.clone()),
    }
}

/// The account-scoped Cloudflare base for one account
/// id (validate-before-save path, no node yet).
///
/// # Errors
/// Named refusal when the account id is missing or
/// malformed.
pub fn cloudflare_base_url(account_id: &str) -> Result<String, String> {
    let account_id = account_id.trim();
    if !valid_account_id(account_id) {
        return Err("Cloudflare Account ID is required (8-64 letters, digits, - or _)".to_string());
    }
    Ok(CLOUDFLARE_BASE_TEMPLATE.replace("{accountId}", account_id))
}

/// Paid flag for one synced model row: the keyless
/// local lane is never paid (models run on this
/// machine), `:free` ids are never paid, everything
/// else keeps the listing's own evidence.
#[must_use]
pub fn synced_model_paid(row: Option<Builtin>, id: &str, listing_paid: bool) -> bool {
    if row.is_some_and(|row| row.keyless()) || id.ends_with(":free") {
        false
    } else if row.is_some_and(|row| row.optional_api_key)
        && OVH_MODELS.iter().any(|(seeded, ..)| *seeded == id)
    {
        // OVH seeded catalogue is the free set; keyed-
        // only extras keep their paid flag.
        false
    } else {
        listing_paid
    }
}

/// Warp-lane refusal for a lane slug: Ollama Local is
/// loopback-only, so a `warp.lanes` entry naming it is
/// a named failure, never a dial through warp egress
/// (unreachable) or a silent direct fallback. `None`
/// when warp is not enabled for the lane (normal
/// direct loopback dial) or the lane may use warp.
#[must_use]
pub fn warp_lane_refusal(lane: &str, warp_enabled_for_lane: bool) -> Option<&'static str> {
    if matches!(lane, "ovh" | "ovhcloud") && warp_enabled_for_lane {
        Some(
            "ovh is a direct lane and cannot use a warp lane; \
             remove ovh from warp lanes",
        )
    } else if lane == "ollama-local" && warp_enabled_for_lane {
        Some(
            "ollama-local is loopback-only and cannot use a warp lane; \
             remove ollama-local from warp lanes",
        )
    } else {
        None
    }
}

/// One seeded `OVHcloud` model (bansos-router
/// `src/upstreams/ovh.ts` `OVH_MODELS`, verbatim caps):
/// bare id, display name, reasoning, context, max
/// output, vision.
pub const OVH_MODELS: [(&str, &str, bool, i64, i64, bool); 17] = [
    ("gpt-oss-120b", "GPT-OSS 120B", true, 131_072, 32_768, false),
    ("gpt-oss-20b", "GPT-OSS 20B", true, 131_072, 32_768, false),
    (
        "DeepSeek-V4.1-Flash-1017",
        "DeepSeek V4.1 Flash",
        true,
        1_048_576,
        32_768,
        false,
    ),
    (
        "Qwen3.5-397B-A17B",
        "Qwen3.5 397B A17B",
        true,
        262_144,
        65_536,
        true,
    ),
    ("Qwen3.8-27B", "Qwen3.8 27B", true, 262_144, 32_768, true),
    ("Qwen3.6-27B", "Qwen3.6 27B", true, 262_144, 65_536, true),
    (
        "qwen3.6-35b-a3b",
        "Qwen3.6 35B A3B",
        true,
        262_144,
        32_768,
        true,
    ),
    ("Qwen3.5-9B", "Qwen3.5 9B", true, 262_144, 65_536, true),
    (
        "qwen3-vl-30b-a3b",
        "Qwen3 VL 30B A3B",
        false,
        32_768,
        32_768,
        true,
    ),
    (
        "nemotron3-nano-30b",
        "Nemotron 3 Nano 30B",
        true,
        262_144,
        32_768,
        false,
    ),
    (
        "nemotron3-omni-30b",
        "Nemotron 3 Omni 30B",
        true,
        131_072,
        32_768,
        true,
    ),
    (
        "gemma-4-26b-a4b",
        "Gemma 4 26B A4B",
        false,
        262_144,
        32_768,
        true,
    ),
    (
        "Mistral-Small-3.2-24B-Instruct-2506",
        "Mistral Small 3.2 24B",
        false,
        131_072,
        16_384,
        true,
    ),
    (
        "Meta-Llama-3_3-70B-Instruct",
        "Llama 3.3 70B",
        false,
        131_072,
        16_384,
        false,
    ),
    (
        "Qwen2.5-VL-72B-Instruct",
        "Qwen2.5 VL 72B",
        false,
        32_768,
        32_768,
        true,
    ),
    (
        "laguna-xs-2.1",
        "Laguna XS 2.1",
        false,
        131_072,
        16_384,
        false,
    ),
    (
        "Olala-v1.0-mini-7A1B",
        "Olala 1.0 Mini 7A1B",
        false,
        32_768,
        16_384,
        false,
    ),
];

fn ovh_model_def(
    id: &str,
    name: &str,
    reasoning: bool,
    context_window: i64,
    max_tokens: i64,
    vision: bool,
) -> router_providers::zen_catalog::ModelDef {
    let mut input = vec!["text".to_string()];
    if vision {
        input.push("image".to_string());
    }
    router_providers::zen_catalog::ModelDef {
        id: id.to_string(),
        name: format!("{name} (OVH)"),
        source: "ovh".to_string(),
        paid: false,
        reasoning,
        context_window,
        max_tokens,
        input,
        compat: router_providers::zen_catalog::Compatibility {
            supports_reasoning_effort: false,
            supports_developer_role: false,
            ..router_providers::zen_catalog::Compatibility::default()
        },
        ..router_providers::zen_catalog::ModelDef::default()
    }
}

/// Non-chat OVH listing rows (bansos `NOT_CHAT_OVH`):
/// embedding/rerank, speech, image, guard and
/// platform rows never publish as chat models.
#[must_use]
pub fn ovh_non_chat(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    [
        "embed",
        "bge",
        "whisper",
        "tts",
        "stable-diffusion",
        "guard",
        "solaria",
        "nvr-",
    ]
    .iter()
    .any(|needle| id.contains(needle))
}

/// Shape a live OVH `GET /models` parse into the
/// published catalogue (bansos `ovhLiveModel`):
/// non-chat rows and rows with no declared context
/// drop; a seeded id keeps its seeded caps/name with
/// the live context winning; an unknown chat row
/// publishes with its listing context and output
/// (16,384 when the listing declares none). Seeded /
/// anonymous-listing rows are free; a keyed-listing
/// row absent from the anonymous listing arrives
/// `paid` (keyed-only catalogue) and stays paid, so
/// free-only sync filters it and sync-all keeps it.
/// Empty result = caller keeps the seeded catalogue.
#[must_use]
pub fn ovh_live_models(
    listed: Vec<router_providers::zen_catalog::ModelDef>,
) -> Vec<router_providers::zen_catalog::ModelDef> {
    listed
        .into_iter()
        .filter(|model| !model.id.is_empty() && !ovh_non_chat(&model.id))
        .filter(|model| model.context_window > 0)
        .map(|model| {
            if let Some((id, name, reasoning, _ctx, out, vision)) =
                OVH_MODELS.iter().find(|(id, ..)| *id == model.id)
            {
                ovh_model_def(id, name, *reasoning, model.context_window, *out, *vision)
            } else {
                let out = if model.max_tokens > 0 {
                    model.max_tokens
                } else {
                    16_384
                };
                let mut def = ovh_model_def(
                    &model.id,
                    &model.id,
                    false,
                    model.context_window,
                    out,
                    false,
                );
                def.paid = model.paid;
                def
            }
        })
        .collect()
}

/// Static fallback rows for a built-in (GLM plan
/// models): bare upstream ids, `source = prefix`,
/// reasoning on, vision where the plan model reads
/// images (glm-5.4 / glm-5.3-flash), paid (plan
/// quota, not a free lane).
#[must_use]
pub fn static_model_defs(row: Builtin) -> Vec<router_providers::zen_catalog::ModelDef> {
    if row.optional_api_key {
        return OVH_MODELS
            .iter()
            .map(|(id, name, reasoning, ctx, out, vision)| {
                ovh_model_def(id, name, *reasoning, *ctx, *out, *vision)
            })
            .collect();
    }
    row.static_models
        .iter()
        .map(|id| {
            let vision = matches!(*id, "glm-5.4" | "glm-5.3-flash");
            let mut input = vec!["text".to_string()];
            if vision {
                input.push("image".to_string());
            }
            router_providers::zen_catalog::ModelDef {
                id: (*id).to_string(),
                name: (*id).to_string(),
                source: row.id.to_string(),
                paid: true,
                reasoning: true,
                context_window: if *id == "glm-5.3-flash" {
                    200_000
                } else {
                    1_000_000
                },
                input,
                ..router_providers::zen_catalog::ModelDef::default()
            }
        })
        .collect()
}
