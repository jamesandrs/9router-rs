// Caveman prompts are JuliusBrussee/caveman v5.1.0
// skill texts verbatim (Apache-2.0; see NOTICE),
// embedded builtin — no external runtime.
pub const CAVEMAN: &str = include_str!("../../assets/prompts/caveman.md");

pub const ULTRACAVE: &str = include_str!("../../assets/prompts/ultracave.md");

pub const MEGACAVE: &str = include_str!("../../assets/prompts/megacave.md");

pub const PONYTAIL_LITE: &str = include_str!("../../assets/prompts/ponytail-lite.md");

pub const PONYTAIL_FULL: &str = include_str!("../../assets/prompts/ponytail-full.md");

pub const PONYTAIL_ULTRA: &str = include_str!("../../assets/prompts/ponytail-ultra.md");

pub const ADHD_LITE: &str = include_str!("../../assets/prompts/adhd-lite.md");

pub const ADHD_FULL: &str = include_str!("../../assets/prompts/adhd-full.md");

/// Mr.Clean core skill (rawwff/mr-clean v2.0.0, MIT;
/// see NOTICE), embedded verbatim apart from the
/// reference-file links, which the gateway resolves by
/// appending the references below on explicit
/// design-pattern / code-review requests only.
pub const MR_CLEAN: &str = include_str!("../../assets/prompts/mr-clean.md");

pub const MR_CLEAN_GOF: &str = include_str!("../../assets/prompts/mr-clean-gof-catalog.md");

pub const MR_CLEAN_REVIEW: &str = include_str!("../../assets/prompts/mr-clean-review-checklist.md");

// ---------- prompt selection (Go Get*Prompt) ----------

/// Canonical Caveman v5.1.0 mode; legacy lite/full
/// resolve to caveman, ultra to ultracave, wenyan*
/// to megacave (upstream legacy resolution).
#[must_use]
pub fn caveman_level(level: &str) -> &'static str {
    match level.trim().to_lowercase().as_str() {
        "ultracave" | "ultra" => "ultracave",
        "megacave" | "wenyan" | "wenyan-lite" | "wenyan-full" | "wenyan-ultra" => "megacave",
        _ => "caveman",
    }
}

#[must_use]
pub fn caveman_prompt(level: &str) -> &'static str {
    match caveman_level(level) {
        "ultracave" => ULTRACAVE,
        "megacave" => MEGACAVE,
        _ => CAVEMAN,
    }
}

/// Go `GetPonytailPrompt`: exact level match, unknown = full.
#[must_use]
pub fn ponytail_prompt(level: &str) -> &'static str {
    match level {
        "lite" => PONYTAIL_LITE,
        "ultra" => PONYTAIL_ULTRA,
        _ => PONYTAIL_FULL,
    }
}

/// Go `GetADHDPrompt`: `lite` exact, everything else full.
#[must_use]
pub fn adhd_prompt(level: &str) -> &'static str {
    if level == "lite" {
        ADHD_LITE
    } else {
        ADHD_FULL
    }
}
