//! R4 test/build/lint handler families.
//!
//! Pure transformers adapted from rtk-ai/rtk v1.4.0
//! (`53db0fe`, Apache-2.0 `src/cmds/{rust,go,python,js,
//! jvm,dotnet,php,ruby,scala,system/ctest}`; see root
//! `NOTICE`, `docs/rtk/README.md`). Claimed names route
//! before TOML; unclaimed shapes fall back to TOML
//! (`dotnet build` -> `dotnet-build` filter, `mvn
//! spring-boot:run` -> `spring-boot` filter); unknown
//! commands pass through. Flag-injection families (JSON
//! reporters, quiet flags) are semantic on plain output
//! and byte-shaped on shaped input; divergence table in
//! `docs/rtk/README.md`. Safety shell in `super`: 10MiB
//! cap, never-worse, fail-open, stderr appended secret-redacted with the
//! transform (R6), failure headers/locations/summaries never dropped, no
//! content logging. Wired by R6 integration.

mod diag;
mod go;
mod js;
mod jvm;
mod lang;
mod python;
mod rust;
mod shaped;

#[cfg(test)]
mod tests;

use super::Verdict;

/// R4 claimed command names: 15 upstream reserved names
/// (`cargo go golangci-lint pytest ruff mypy sqlfluff
/// vitest tsc next lint prettier playwright prisma
/// ctest`) plus plain spellings upstream rewrites into
/// those handlers. `format`/`test`/`err` meta-wrappers
/// stay R5; `biome`/`oxlint`/`ty`/`basedpyright` stay
/// TOML filters upstream, so they are not claimed here.
pub const CHECK_COMMANDS: &[&str] = &[
    "cargo",
    "cargo-nextest",
    "go",
    "golangci-lint",
    "pytest",
    "ruff",
    "mypy",
    "flake8",
    "sqlfluff",
    "python",
    "python3",
    "vitest",
    "jest",
    "mocha",
    "tsc",
    "eslint",
    "lint",
    "prettier",
    "next",
    "ng",
    "playwright",
    "prisma",
    "gradle",
    "gradlew",
    "mvn",
    "mvnw",
    "sbt",
    "dotnet",
    "phpunit",
    "paratest",
    "pest",
    "phpstan",
    "pint",
    "ecs",
    "artisan",
    "rspec",
    "rubocop",
    "rake",
    "ctest",
];

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    match prog {
        "cargo" => rust::handle(args, stdout),
        "cargo-nextest" => {
            let mut full = vec!["nextest".to_string()];
            full.extend(args.iter().cloned());
            rust::handle(&full, stdout)
        }
        "go" => go::handle_go(args, stdout),
        "golangci-lint" => go::handle_golangci(args, stdout),
        "pytest" | "ruff" | "mypy" | "flake8" | "sqlfluff" => python::handle(prog, args, stdout),
        "python" | "python3" => python_module(args, stdout),
        "vitest" | "jest" | "mocha" | "tsc" | "eslint" | "lint" | "prettier" | "next" | "ng"
        | "playwright" | "prisma" => js::handle(prog, args, stdout),
        "gradle" | "gradlew" | "mvn" | "mvnw" | "sbt" => jvm::handle(prog, args, stdout),
        "dotnet" | "phpunit" | "paratest" | "pest" | "phpstan" | "pint" | "ecs" | "artisan"
        | "rspec" | "rubocop" | "rake" | "ctest" => lang::handle(prog, args, stdout),
        _ => ("check", Verdict::Unclaimed),
    }
}

/// `python -m pytest|ruff|mypy|flake8|sqlfluff ...` maps
/// to the module handler; every other python shape is
/// unclaimed (TOML fallback / passthrough).
fn python_module(args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if args.first().map(String::as_str) == Some("-m")
        && let Some(module) = args.get(1).map(String::as_str)
        && matches!(module, "pytest" | "ruff" | "mypy" | "flake8" | "sqlfluff")
    {
        return python::handle(module, &args[2..], stdout);
    }
    ("python", Verdict::Unclaimed)
}
