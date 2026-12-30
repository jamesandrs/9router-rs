//! Built-in API-key providers (Google Gemini API +
//! `TokenHarbor`, Harry 2026-12-29): registry rows that
//! materialize as internal openai-compatible nodes on
//! first connection create, so connection CRUD, vault
//! sealing, model sync, catalog, chat routing, cooldown
//! and export all reuse the custom-node machinery
//! unchanged. The node prefix is the catalog id
//! (`gemini` / `tokenharbor`, both reserved prefixes a
//! user node can never claim); the node id keeps the
//! custom shape (`openai-compatible-chat-<id>`) so
//! model-sync cache/settings keys stay in the node-id
//! family. An operator may repoint the node's `base_url`
//! (proxy/mirror) through the node update route; the
//! prefix and type are locked. Deleting the node is the
//! reset path: the next connection create re-seeds it
//! from this registry.
//!
//! Surfaces are the providers' OpenAI-compatible ones,
//! verified on their official docs 2026-12-29:
//! - Google: `Gemini` API `OpenAI` compatibility,
//!   `https://generativelanguage.googleapis.com/v1beta/openai`,
//!   Bearer Gemini API key, `GET {base}/models`,
//!   `POST {base}/chat/completions` (streaming incl.).
//!   The native `generateContent` surface is a named
//!   remainder, not implemented here.
//! - `TokenHarbor`: `https://tokenharbor.ai/v1`, Bearer
//!   `thk_live_…` key, `GET {base}/models` (401 without
//!   a key), `OpenAI` chat completions; `:free` model ids
//!   ride the free allowance. Its Anthropic-compatible
//!   surface (`https://tokenharbor.ai`, `/v1/messages`)
//!   is a named remainder: chat here is OpenAI-shaped.
//!
//! Neither listing is public, so neither catalog entry
//! advertises a suggested-models fetcher; the model
//! list comes from the connection-key sync instead.

/// One built-in API-key provider registry row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    /// Catalog id, model prefix and connection
    /// `provider` spelling (UI/Go slug).
    pub id: &'static str,
    /// Display name (catalog + seeded node name).
    pub name: &'static str,
    /// OpenAI-compatible base URL; every endpoint
    /// derives from it via `router_providers::endpoint`.
    pub base_url: &'static str,
    /// Provider website (catalog link).
    pub website: &'static str,
    /// API-key signup page (catalog notice).
    pub signup_url: &'static str,
    /// Catalog accent color.
    pub color: &'static str,
    /// Catalog icon name.
    pub icon: &'static str,
}

/// Every built-in API-key provider this build routes.
pub const BUILTINS: [Builtin; 2] = [
    Builtin {
        id: "gemini",
        name: "Google Gemini API",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        website: "https://ai.google.dev/gemini-api",
        signup_url: "https://aistudio.google.com/apikey",
        color: "#4285F4",
        icon: "sparkles",
    },
    Builtin {
        id: "tokenharbor",
        name: "TokenHarbor",
        base_url: "https://tokenharbor.ai/v1",
        website: "https://tokenharbor.ai",
        signup_url: "https://tokenharbor.ai/dashboard/api-keys",
        color: "#0EA5A4",
        icon: "anchor",
    },
];

impl Builtin {
    /// Internal node id for this provider (custom-node
    /// id family; also its model-sync cache key).
    #[must_use]
    pub fn node_id(&self) -> String {
        format!("openai-compatible-chat-{}", self.id)
    }

    /// Models-listing URL derived from the base.
    #[must_use]
    pub fn models_url(&self) -> String {
        router_providers::endpoint(self.base_url, "models")
    }
}

/// Resolve a connection/validate `provider` spelling to
/// a built-in row: the catalog id, plus `google` for
/// the Gemini API (Harry's "google api" spelling; the
/// pricing alias table already maps gemini -> google).
#[must_use]
pub fn builtin(spelling: &str) -> Option<Builtin> {
    let spelling = spelling.trim();
    BUILTINS
        .into_iter()
        .find(|row| row.id == spelling || (row.id == "gemini" && spelling == "google"))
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
/// catalog id (`gemini` / `tokenharbor`) — the same
/// identity before seeding, in connection rows, and in
/// the catalog — never the internal node id
/// (`openai-compatible-chat-<id>`), which is only a
/// model-sync cache/settings key. A user custom node
/// keeps its node id, its public identity everywhere.
#[must_use]
pub fn provider_id_for_node(node: &super::Node) -> &str {
    row_for_node(node).map_or(node.id.as_str(), |row| row.id)
}

/// Normalize one listed model id for a built-in prefix.
/// Google's OpenAI-compat listing spells ids
/// `models/gemini-…`; the chat surface takes the bare
/// `gemini-…` id, so the resource prefix strips here
/// (catalog id `gemini/gemini-…`, bare upstream id
/// unchanged for every other provider).
#[must_use]
pub fn normalize_model_id(prefix: &str, id: &str) -> String {
    if prefix == "gemini" {
        id.strip_prefix("models/").unwrap_or(id).to_string()
    } else {
        id.to_string()
    }
}
