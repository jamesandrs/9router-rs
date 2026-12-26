use serde_json::{Value, json};

use super::super::registry::Registry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Project,
    User,
}

impl SourceKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "project" => Some(Self::Project),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceStatus {
    /// No file (or no project path configured).
    Missing,
    /// Valid file, no trust hash recorded.
    Untrusted,
    /// Valid file, hash matches the trust store.
    Trusted,
    /// Valid file, hash differs from the trust store
    /// (edited after trust): silently skipped.
    Changed,
    /// File present but unusable (path escape, oversize,
    /// non-UTF8, parse/schema error): skipped whole.
    Invalid,
}

impl SourceStatus {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Untrusted => "untrusted",
            Self::Trusted => "trusted",
            Self::Changed => "changed",
            Self::Invalid => "invalid",
        }
    }
}

/// One structured warning. Codes + filter names only;
/// never file content, patterns, or parser snippets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceWarning {
    pub code: &'static str,
    pub filter: Option<String>,
    pub detail: Option<String>,
}

impl SourceWarning {
    pub(super) fn new(code: &'static str) -> Self {
        Self {
            code,
            filter: None,
            detail: None,
        }
    }

    pub(super) fn filter(code: &'static str, filter: &str) -> Self {
        Self {
            code,
            filter: Some(filter.to_string()),
            detail: None,
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "filter": self.filter,
            "detail": self.detail,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterSummary {
    /// Namespaced id: `user:<name>` / `project:<name>`.
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub match_command: String,
}

#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub kind: SourceKind,
    /// Configured/display path (never file content).
    pub path: Option<String>,
    pub status: SourceStatus,
    /// Full SHA-256 of the current file, when readable.
    pub hash: Option<String>,
    /// Trust-store hash for this source, when recorded.
    pub trusted_hash: Option<String>,
    pub filters: Vec<FilterSummary>,
    pub warnings: Vec<SourceWarning>,
}

impl SourceInfo {
    pub(super) fn missing(kind: SourceKind, path: Option<String>) -> Self {
        Self {
            kind,
            path,
            status: SourceStatus::Missing,
            hash: None,
            trusted_hash: None,
            filters: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "source": self.kind.label(),
            "path": self.path,
            "status": self.status.label(),
            "hash": self.hash,
            "hashPrefix": self.hash.as_deref().map(|h| &h[..12.min(h.len())]),
            "trustedHashPrefix":
                self.trusted_hash.as_deref().map(|h| &h[..12.min(h.len())]),
            "filterCount": self.filters.len(),
            "filters": self.filters.iter().map(|f| json!({
                "id": f.id,
                "name": f.name,
                "description": f.description.clone().unwrap_or_default(),
                "matchCommand": f.match_command,
            })).collect::<Vec<_>>(),
            "warnings": self.warnings.iter().map(SourceWarning::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Loaded custom sources + the merged registry
/// (trusted project -> trusted user -> builtin).
#[derive(Debug)]
pub struct LoadedSources {
    pub registry: Registry,
    /// Project first, then user (precedence order).
    pub sources: Vec<SourceInfo>,
}

impl LoadedSources {
    #[must_use]
    pub fn source(&self, kind: SourceKind) -> Option<&SourceInfo> {
        self.sources.iter().find(|s| s.kind == kind)
    }

    #[must_use]
    pub fn custom_filter_count(&self) -> usize {
        self.sources
            .iter()
            .filter(|s| s.status == SourceStatus::Trusted)
            .map(|s| s.filters.len())
            .sum()
    }

    #[must_use]
    pub fn warning_count(&self) -> usize {
        self.sources.iter().map(|s| s.warnings.len()).sum()
    }

    /// Doctor fragment: per-source status/counts/warnings.
    #[must_use]
    pub fn doctor_fragment(&self) -> String {
        let parts: Vec<String> = self
            .sources
            .iter()
            .map(|s| {
                format!(
                    "{} {} ({} filters, {} warnings)",
                    s.kind.label(),
                    s.status.label(),
                    s.filters.len(),
                    s.warnings.len()
                )
            })
            .collect();
        format!("custom filters {}", parts.join(", "))
    }
}
