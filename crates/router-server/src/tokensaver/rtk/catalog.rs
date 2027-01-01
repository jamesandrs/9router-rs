//! Embedded builtin TOML catalog (R2 of the RTK rework).
//!
//! The 62 files under `filters/` are vendored **verbatim** from
//! [rtk-ai/rtk](https://github.com/rtk-ai/rtk) v1.4.0
//! (`53db0fe8254ac6589b4c7f8ff8e4d00b880a3a56`)
//! `src/filters/*.toml` (Apache-2.0; see root `NOTICE` and
//! `docs/rtk/README.md`). One file per filter, names match
//! upstream, inline `[[tests.*]]` preserved. Byte identity is
//! recorded in `docs/rtk/builtin-filters.sha256`
//! (`sha256sum -c docs/rtk/builtin-filters.sha256` from the
//! repo root) and was verified file-by-file against the pin
//! when vendored. Do not hand-edit a vendored file: re-vendor
//! from a new pin and regenerate the hash manifest instead.
//!
//! Embedding mirrors upstream `build.rs` exactly, without a
//! build script: sources are concatenated in alphabetical
//! file-name order, each preceded by a `# --- <file> ---`
//! header and followed by a blank line, with
//! `schema_version = 1` prepended once (builtin files carry no
//! schema line upstream). The concatenated text is parsed and
//! compiled once, lazily, into a static [`Registry`]; load
//! warnings are kept structured alongside it (warn-and-skip,
//! never block). Lookup order inside the registry is
//! `BTreeMap` filter-name order, first match wins, unknown
//! commands pass through. R6 wired this catalog into
//! the request path; user/project filter overrides with
//! SHA-256 trust (R8, `custom`) merge over this catalog
//! at load time — this module is the builtin layer only.

use super::registry::{LoadWarning, Registry};
use std::fmt::Write as _;
use std::sync::LazyLock;

/// Vendored filter sources in upstream alphabetical order:
/// `(file name, verbatim TOML)`.
pub const BUILTIN_FILTER_SOURCES: &[(&str, &str)] = &[
    (
        "ansible-playbook.toml",
        include_str!("filters/ansible-playbook.toml"),
    ),
    (
        "basedpyright.toml",
        include_str!("filters/basedpyright.toml"),
    ),
    ("biome.toml", include_str!("filters/biome.toml")),
    (
        "brew-install.toml",
        include_str!("filters/brew-install.toml"),
    ),
    (
        "bundle-install.toml",
        include_str!("filters/bundle-install.toml"),
    ),
    (
        "composer-install.toml",
        include_str!("filters/composer-install.toml"),
    ),
    ("df.toml", include_str!("filters/df.toml")),
    (
        "dotnet-build.toml",
        include_str!("filters/dotnet-build.toml"),
    ),
    ("du.toml", include_str!("filters/du.toml")),
    (
        "fail2ban-client.toml",
        include_str!("filters/fail2ban-client.toml"),
    ),
    ("gcc.toml", include_str!("filters/gcc.toml")),
    ("gcloud.toml", include_str!("filters/gcloud.toml")),
    ("hadolint.toml", include_str!("filters/hadolint.toml")),
    ("helm.toml", include_str!("filters/helm.toml")),
    ("iptables.toml", include_str!("filters/iptables.toml")),
    ("jira.toml", include_str!("filters/jira.toml")),
    ("jj.toml", include_str!("filters/jj.toml")),
    ("jq.toml", include_str!("filters/jq.toml")),
    ("just.toml", include_str!("filters/just.toml")),
    ("liquibase.toml", include_str!("filters/liquibase.toml")),
    ("make.toml", include_str!("filters/make.toml")),
    (
        "markdownlint.toml",
        include_str!("filters/markdownlint.toml"),
    ),
    ("mise.toml", include_str!("filters/mise.toml")),
    ("mix-compile.toml", include_str!("filters/mix-compile.toml")),
    ("mix-format.toml", include_str!("filters/mix-format.toml")),
    ("nx.toml", include_str!("filters/nx.toml")),
    ("ollama.toml", include_str!("filters/ollama.toml")),
    ("oxlint.toml", include_str!("filters/oxlint.toml")),
    ("ping.toml", include_str!("filters/ping.toml")),
    ("pio-run.toml", include_str!("filters/pio-run.toml")),
    (
        "poetry-install.toml",
        include_str!("filters/poetry-install.toml"),
    ),
    ("pre-commit.toml", include_str!("filters/pre-commit.toml")),
    ("ps.toml", include_str!("filters/ps.toml")),
    (
        "pulumi-destroy.toml",
        include_str!("filters/pulumi-destroy.toml"),
    ),
    (
        "pulumi-preview.toml",
        include_str!("filters/pulumi-preview.toml"),
    ),
    (
        "pulumi-refresh.toml",
        include_str!("filters/pulumi-refresh.toml"),
    ),
    (
        "pulumi-stack.toml",
        include_str!("filters/pulumi-stack.toml"),
    ),
    ("pulumi-up.toml", include_str!("filters/pulumi-up.toml")),
    (
        "quarto-render.toml",
        include_str!("filters/quarto-render.toml"),
    ),
    ("rsync.toml", include_str!("filters/rsync.toml")),
    ("shellcheck.toml", include_str!("filters/shellcheck.toml")),
    (
        "shopify-theme.toml",
        include_str!("filters/shopify-theme.toml"),
    ),
    ("skopeo.toml", include_str!("filters/skopeo.toml")),
    ("sops.toml", include_str!("filters/sops.toml")),
    ("spring-boot.toml", include_str!("filters/spring-boot.toml")),
    ("ssh.toml", include_str!("filters/ssh.toml")),
    ("stat.toml", include_str!("filters/stat.toml")),
    ("swift-build.toml", include_str!("filters/swift-build.toml")),
    (
        "systemctl-status.toml",
        include_str!("filters/systemctl-status.toml"),
    ),
    ("task.toml", include_str!("filters/task.toml")),
    (
        "terraform-plan.toml",
        include_str!("filters/terraform-plan.toml"),
    ),
    ("tofu-fmt.toml", include_str!("filters/tofu-fmt.toml")),
    ("tofu-init.toml", include_str!("filters/tofu-init.toml")),
    ("tofu-plan.toml", include_str!("filters/tofu-plan.toml")),
    (
        "tofu-validate.toml",
        include_str!("filters/tofu-validate.toml"),
    ),
    ("trunk-build.toml", include_str!("filters/trunk-build.toml")),
    ("turbo.toml", include_str!("filters/turbo.toml")),
    ("ty.toml", include_str!("filters/ty.toml")),
    ("uv-sync.toml", include_str!("filters/uv-sync.toml")),
    ("xcodebuild.toml", include_str!("filters/xcodebuild.toml")),
    ("yadm.toml", include_str!("filters/yadm.toml")),
    ("yamllint.toml", include_str!("filters/yamllint.toml")),
];

/// The concatenated builtin TOML, byte-for-byte as upstream
/// `build.rs` produces `builtin_filters.toml`: schema prepend,
/// per-file `# --- <file> ---` header, file content, blank
/// line. Built once on first use.
#[must_use]
pub fn builtin_toml() -> &'static str {
    static TOML: LazyLock<String> = LazyLock::new(|| {
        let mut combined = String::from("schema_version = 1\n\n");
        for (name, content) in BUILTIN_FILTER_SOURCES {
            let _ = writeln!(combined, "# --- {name} ---");
            combined.push_str(content);
            combined.push_str("\n\n");
        }
        combined
    });
    &TOML
}

/// Compiled builtin registry plus its structured load
/// warnings, built once on first use. A filter that fails to
/// compile is skipped with a warning, never a panic; the
/// vendored catalog compiles 62/62 with no hard warnings
/// (shadow/reserved notes, if any, stay in
/// [`builtin_warnings`]).
#[must_use]
pub fn builtin() -> &'static Registry {
    &catalog().0
}

/// Warn-and-skip events from compiling the builtin catalog,
/// in load order. Empty of hard failures for the vendored
/// pin; `ShadowedReserved` entries record filters whose
/// `match_command` also matches a Rust-handled command name
/// (those families land R3-R5 and route before TOML then).
#[must_use]
pub fn builtin_warnings() -> &'static [LoadWarning] {
    &catalog().1
}

fn catalog() -> &'static (Registry, Vec<LoadWarning>) {
    static CATALOG: LazyLock<(Registry, Vec<LoadWarning>)> =
        LazyLock::new(|| Registry::from_toml(builtin_toml(), "builtin"));
    &CATALOG
}
