// Prompt texts are Go's constants verbatim
// (prompts.go + caveman.go ID block, shared tails resolved).

pub const CAVEMAN_LITE: &str = include_str!("../../assets/prompts/caveman-lite.md");

pub const CAVEMAN_FULL: &str = include_str!("../../assets/prompts/caveman-full.md");

pub const CAVEMAN_ULTRA: &str = include_str!("../../assets/prompts/caveman-ultra.md");

pub const PONYTAIL_LITE: &str = include_str!("../../assets/prompts/ponytail-lite.md");

pub const PONYTAIL_FULL: &str = include_str!("../../assets/prompts/ponytail-full.md");

pub const PONYTAIL_ULTRA: &str = include_str!("../../assets/prompts/ponytail-ultra.md");

pub const ADHD_LITE: &str = include_str!("../../assets/prompts/adhd-lite.md");

pub const ADHD_FULL: &str = include_str!("../../assets/prompts/adhd-full.md");

// ---------- prompt selection (Go Get*Prompt) ----------

/// Go `GetCavemanPrompt`: level trimmed + lower-cased;
/// `adhd` yields the ADHD full prompt; unknown = full.
#[must_use]
pub fn caveman_prompt(level: &str) -> &'static str {
    match level.trim().to_lowercase().as_str() {
        "lite" => CAVEMAN_LITE,
        "ultra" => CAVEMAN_ULTRA,
        "adhd" => ADHD_FULL,
        // Lite/full/ultra only: wenyan levels heal to full.
        _ => CAVEMAN_FULL,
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
