//! R1+R2 tests: R0 corpus replay against the production
//! embedded catalog (151 inline fixtures, byte-exact under
//! upstream verify trimming), catalog inventory/matching,
//! synthetic stage/validation
//! edges the builtin catalog does not cover (`replace`,
//! `head_lines`, anchored branches, strip/keep exclusion), and
//! bounded deterministic fuzz (never panic, fail-open,
//! never-worse through `compress`).

use super::catalog::{BUILTIN_FILTER_SOURCES, builtin, builtin_toml, builtin_warnings};
use super::engine::{Lossiness, MAX_INPUT_BYTES, Passthrough, apply, apply_with_info, compress};
use super::registry::{LoadWarning, Registry};

fn registry(toml: &str) -> Registry {
    let (registry, warnings) = Registry::from_toml(toml, "test");
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    registry
}

fn one_filter(body: &str) -> Registry {
    registry(&format!(
        "schema_version = 1\n[filters.demo]\nmatch_command = '^demo\\b'\n{body}\n"
    ))
}

#[test]
fn corpus_151_inline_fixtures_byte_exact() {
    // Production embedded catalog (R2), not a test fixture:
    // the R0 test-only concat was deleted as redundant.
    let registry = builtin();
    let hard: Vec<_> = builtin_warnings()
        .iter()
        .filter(|w| !matches!(w, LoadWarning::ShadowedReserved { .. }))
        .collect();
    assert!(hard.is_empty(), "hard warnings: {hard:?}");
    assert_eq!(registry.len(), 62);
    let inline_total: usize = registry.inline_tests().values().map(Vec::len).sum();
    assert_eq!(inline_total, 151);

    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/rtk/toml-inline.json"))
            .expect("corpus json");
    let fixtures = corpus["fixtures"].as_array().expect("fixtures array");
    assert_eq!(fixtures.len(), 151);
    let mut exact_untrimmed = 0usize;
    for fixture in fixtures {
        let name = fixture["filter"].as_str().expect("filter");
        let filter = registry.get(name).expect("filter compiled");
        assert_eq!(
            filter.match_command,
            fixture["match_command"].as_str().expect("match_command"),
            "{}",
            fixture["id"]
        );
        let actual = apply(filter, fixture["input"].as_str().expect("input"));
        let expected = fixture["expected"].as_str().expect("expected");
        if actual == expected {
            exact_untrimmed += 1;
        }
        // Upstream `rtk verify` trims trailing newlines both
        // sides (TOML multiline strings end with one).
        assert_eq!(
            actual.trim_end_matches('\n'),
            expected.trim_end_matches('\n'),
            "fixture {}",
            fixture["id"]
        );
    }
    assert_eq!(exact_untrimmed, 149);
    println!("corpus: 151/151 trimmed-exact, {exact_untrimmed}/151 untrimmed-exact");
}

#[test]
fn replace_chained_backrefs_line_by_line() {
    let reg = one_filter(
        "replace = [\n\
         { pattern = '(\\d+)ms', replacement = '$1 ms' },\n\
         { pattern = 'took (\\d+) ms', replacement = 'took [$1]' },\n\
         ]",
    );
    let filter = reg.get("demo").expect("demo");
    assert_eq!(
        apply(filter, "took 42ms\ntook 7ms\nplain"),
        "took [42]\ntook [7]\nplain"
    );
}

#[test]
fn head_tail_and_max_markers_exact() {
    let input = "1\n2\n3\n4\n5\n6";
    let reg = one_filter("head_lines = 2\ntail_lines = 2");
    assert_eq!(
        apply(reg.get("demo").expect("demo"), input),
        "1\n2\n... (2 lines omitted)\n5\n6"
    );
    let reg = one_filter("head_lines = 2");
    let (out, loss) = apply_with_info(reg.get("demo").expect("demo"), input);
    assert_eq!(out, "1\n2\n... (4 lines omitted)");
    assert_eq!(loss, Lossiness::Tail { tail_offset: 3 });
    let reg = one_filter("tail_lines = 2");
    assert_eq!(
        apply(reg.get("demo").expect("demo"), input),
        "... (4 lines omitted)\n5\n6"
    );
    // max_lines counts pre-marker lines; result can be max + 1.
    let reg = one_filter("head_lines = 4\nmax_lines = 3");
    assert_eq!(
        apply(reg.get("demo").expect("demo"), input),
        "1\n2\n3\n... (2 lines truncated)"
    );
    let reg = one_filter("max_lines = 2");
    let (out, loss) = apply_with_info(reg.get("demo").expect("demo"), input);
    assert_eq!(out, "1\n2\n... (4 lines truncated)");
    assert_eq!(loss, Lossiness::Tail { tail_offset: 3 });
    // No cut when within limits.
    let reg = one_filter("head_lines = 3\ntail_lines = 3");
    assert_eq!(apply(reg.get("demo").expect("demo"), input), input);
}

#[test]
fn match_output_unless_and_on_empty() {
    let reg = one_filter(
        "match_output = [{ pattern = 'BUILD OK', message = 'ok', \
         unless = 'warning|error' }]\non_empty = 'demo: nothing'",
    );
    let filter = reg.get("demo").expect("demo");
    assert_eq!(apply(filter, "noise\nBUILD OK\nmore"), "ok");
    assert_eq!(
        apply(filter, "BUILD OK\nwarning: x"),
        "BUILD OK\nwarning: x"
    );
    let reg = one_filter("strip_lines_matching = ['^noise']\non_empty = 'demo: nothing'");
    assert_eq!(
        apply(reg.get("demo").expect("demo"), "noise a\nnoise b"),
        "demo: nothing"
    );
    // on_empty can exceed input at apply level (documented
    // upstream exception); compress enforces never-worse.
    let outcome = compress(&reg, "demo run", "noise", None);
    assert_eq!(outcome.output, "noise");
    assert_eq!(outcome.passthrough, Some(Passthrough::NeverWorse));
    assert_eq!(outcome.filter.as_deref(), Some("demo"));
}

#[test]
fn strip_keep_ansi_truncate_unicode() {
    let reg = one_filter("strip_ansi = true\nkeep_lines_matching = ['error|warn']");
    assert_eq!(
        apply(
            reg.get("demo").expect("demo"),
            "\u{1b}[31merror: boom\u{1b}[0m\ninfo ok\nwarn: slow"
        ),
        "error: boom\nwarn: slow"
    );
    let reg = one_filter("truncate_lines_at = 5");
    let filter = reg.get("demo").expect("demo");
    assert_eq!(apply(filter, "привет мир\nприве\nab"), "пр...\nприве\nab");
    let reg = one_filter("truncate_lines_at = 2");
    assert_eq!(apply(reg.get("demo").expect("demo"), "hello"), "...");
}

#[test]
fn exclude_command_and_unknown_passthrough() {
    let reg = registry(
        "schema_version = 1\n[filters.jj]\nmatch_command = '^jj\\b'\n\
         exclude_command = '^jj (diff|show)'\nstrip_lines_matching = ['^@']\n",
    );
    let hit = compress(&reg, "jj log", "@ abc\nkeep", None);
    assert_eq!(hit.output, "keep");
    assert_eq!(hit.filter.as_deref(), Some("jj"));
    let excluded = compress(&reg, "jj diff", "@ abc\nkeep", None);
    assert_eq!(excluded.output, "@ abc\nkeep");
    assert_eq!(excluded.passthrough, Some(Passthrough::UnknownCommand));
    let unknown = compress(&reg, "some-unknown-tool --x", "raw\noutput", None);
    assert_eq!(unknown.output, "raw\noutput");
    assert_eq!(unknown.filter, None);
    assert_eq!(unknown.passthrough, Some(Passthrough::UnknownCommand));
}

#[test]
fn filter_stderr_merges_stdout_plus_stderr() {
    let reg = one_filter("filter_stderr = true\nstrip_lines_matching = ['^banner']");
    let merged = compress(&reg, "demo", "real\n", Some("banner x\nerr line"));
    assert_eq!(merged.output, "real\nerr line");
    assert!(merged.stderr_merged);
    let reg = one_filter("strip_lines_matching = ['^banner']");
    let plain = compress(&reg, "demo", "real", Some("banner x"));
    assert_eq!(plain.output, "real");
    assert!(!plain.stderr_merged);
}

#[test]
fn validation_warn_and_skip_never_block() {
    // Unanchored top-level branch: filter ignored, sibling loads.
    let (reg, warnings) = Registry::from_toml(
        "schema_version = 1\n\
         [filters.bad]\nmatch_command = '^make|make'\n\
         [filters.good]\nmatch_command = '(?i)^make\\b|^gmake\\b'\n\
         [filters.grouped]\nmatch_command = '^(?:ninja|meson)\\b'\n\
         [filters.class]\nmatch_command = '^a[|]b'\n",
        "test",
    );
    assert_eq!(reg.len(), 3);
    assert!(matches!(
        warnings.as_slice(),
        [LoadWarning::UnanchoredMatch { filter, .. }] if filter == "bad"
    ));
    // Strip XOR keep, invalid regex: compile-error skip.
    let (reg, warnings) = Registry::from_toml(
        "schema_version = 1\n\
         [filters.both]\nmatch_command = '^both'\n\
         strip_lines_matching = ['x']\nkeep_lines_matching = ['y']\n\
         [filters.broken]\nmatch_command = '^broken('\n\
         [filters.ok]\nmatch_command = '^ok'\n",
        "test",
    );
    assert_eq!(reg.len(), 1);
    assert_eq!(warnings.len(), 2);
    assert!(
        warnings
            .iter()
            .all(|w| matches!(w, LoadWarning::CompileError { .. }))
    );
    // Schema version, unknown field, malformed TOML: whole file
    // skipped, empty registry, passthrough still works.
    for (content, kind) in [
        (
            "schema_version = 2\n[filters.x]\nmatch_command = '^x'\n",
            "schema",
        ),
        (
            "schema_version = 1\n[filters.x]\nmatch_command = '^x'\nbogus = 1\n",
            "parse",
        ),
        ("schema_version = [", "parse"),
        ("[filters.x]\nmatch_command = '^x'\n", "parse"),
    ] {
        let (reg, warnings) = Registry::from_toml(content, "test");
        assert!(reg.is_empty(), "{kind}");
        assert_eq!(warnings.len(), 1, "{kind}");
        let outcome = compress(&reg, "x run", "raw", None);
        assert_eq!(outcome.output, "raw");
    }
    // Builtin-prepend: no schema_version line needed.
    let (reg, warnings) =
        Registry::from_builtin_concat("[filters.x]\nmatch_command = '^x'\n", "builtin");
    assert_eq!(warnings, Vec::new());
    assert_eq!(reg.len(), 1);
    // Shadow warning for Rust-handled names; filter still loads.
    let (reg, warnings) = Registry::from_toml(
        "schema_version = 1\n[filters.gitx]\nmatch_command = '^git\\b'\n",
        "test",
    );
    assert_eq!(reg.len(), 1);
    assert!(matches!(
        warnings.as_slice(),
        [LoadWarning::ShadowedReserved { command, .. }] if command == "git"
    ));
}

#[test]
fn first_match_name_order_and_oversized() {
    // BTreeMap order: alpha before zeta regardless of file order.
    let reg = registry(
        "schema_version = 1\n\
         [filters.zeta]\nmatch_command = '^demo'\non_empty = 'z'\n\
         strip_lines_matching = ['.']\n\
         [filters.alpha]\nmatch_command = '^demo'\non_empty = 'a'\n\
         strip_lines_matching = ['.']\n",
    );
    assert_eq!(reg.find("demo x").map(|f| f.name.as_str()), Some("alpha"));
    let big = "x".repeat(MAX_INPUT_BYTES + 1);
    let outcome = compress(&reg, "demo x", &big, None);
    assert_eq!(outcome.passthrough, Some(Passthrough::OversizedInput));
    assert_eq!(outcome.output.len(), big.len());
}

#[test]
fn builtin_catalog_62_compile_once_inventory() {
    assert_eq!(BUILTIN_FILTER_SOURCES.len(), 62);
    let files: Vec<&str> = BUILTIN_FILTER_SOURCES.iter().map(|(n, _)| *n).collect();
    let mut sorted = files.clone();
    sorted.sort_unstable();
    assert_eq!(files, sorted, "alphabetical concat order");
    // Upstream build.rs concat shape: schema prepend once,
    // per-file header in order.
    let toml = builtin_toml();
    assert!(toml.starts_with("schema_version = 1\n\n# --- ansible-playbook.toml ---\n"));
    let mut at = 0;
    for name in &files {
        let header = format!("# --- {name} ---\n");
        let pos = toml[at..].find(&header).expect("header in order") + at;
        at = pos + header.len();
    }
    assert_eq!(toml.matches("# --- ").count(), 62);
    // Compile-once static registry.
    assert!(std::ptr::eq(builtin(), builtin()));
    assert_eq!(builtin().len(), 62);
    // Inventory metadata in BTreeMap first-match order, names
    // equal vendored file stems, descriptions all present.
    let inventory = builtin().inventory();
    assert_eq!(inventory.len(), 62);
    let stems: Vec<&str> = files.iter().map(|f| f.trim_end_matches(".toml")).collect();
    let names: Vec<&str> = inventory.iter().map(|i| i.name).collect();
    assert_eq!(names, stems);
    for info in &inventory {
        assert!(
            info.description.is_some_and(|d| !d.is_empty()),
            "{}",
            info.name
        );
        assert!(info.match_command.starts_with('^'), "{}", info.name);
    }
    // Shadow/reserved inventory at the pin: zero warnings of
    // any kind — no vendored filter's match_command matches a
    // RUST_HANDLED_COMMANDS name, so nothing is shadowed
    // before the R3-R5 handler families land.
    assert_eq!(builtin_warnings(), &[] as &[LoadWarning]);
    // Unknown command passes through the production catalog.
    let outcome = compress(builtin(), "some-unknown-tool --x", "raw\noutput", None);
    assert_eq!(outcome.output, "raw\noutput");
    assert_eq!(outcome.filter, None);
    assert_eq!(outcome.passthrough, Some(Passthrough::UnknownCommand));
}

#[test]
fn builtin_representative_command_matches_each_filter() {
    // One representative command per filter from the R0 corpus
    // (authored to match match_command); first-match lookup
    // must resolve to that filter, proving no earlier catalog
    // filter shadows it.
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/rtk/toml-inline.json"))
            .expect("corpus json");
    let mut seen = std::collections::BTreeMap::new();
    for fixture in corpus["fixtures"].as_array().expect("fixtures array") {
        seen.entry(fixture["filter"].as_str().expect("filter"))
            .or_insert(fixture["command"].as_str().expect("command"));
    }
    assert_eq!(seen.len(), 62);
    for (filter, command) in seen {
        assert_eq!(
            builtin().find(command).map(|f| f.name.as_str()),
            Some(filter),
            "command {command:?} must first-match {filter}"
        );
    }
}

/// Deterministic xorshift for bounded fuzz; no new dev-dep.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[usize::try_from(self.next() % items.len() as u64).unwrap_or_default()]
    }
}

#[test]
fn fuzz_bounded_never_panic_fail_open_never_worse() {
    let reg = registry(
        "schema_version = 1\n\
         [filters.demo]\nmatch_command = '^demo\\b'\nstrip_ansi = true\n\
         replace = [{ pattern = '(\\d+)', replacement = '[$1]' }]\n\
         match_output = [{ pattern = 'DONE', message = 'done', unless = 'error' }]\n\
         strip_lines_matching = ['^noise', '^\\s*$']\n\
         truncate_lines_at = 24\nhead_lines = 5\ntail_lines = 3\n\
         max_lines = 9\non_empty = 'demo: empty'\n",
    );
    let pieces = [
        "noise line",
        "error: boom",
        "DONE",
        "took 123ms",
        "",
        "   ",
        "\u{1b}[32mgreen\u{1b}[0m",
        "привет мир тест",
        "a very long line of output here ok",
        "warn: careful",
        "@@@",
        "tab\there",
        "trailing space ",
    ];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..2000 {
        let lines = usize::try_from(rng.next() % 30).unwrap_or_default();
        let input = (0..lines)
            .map(|_| rng.pick(&pieces))
            .collect::<Vec<_>>()
            .join("\n");
        let outcome = compress(&reg, "demo run", &input, None);
        assert!(outcome.output.len() <= input.len(), "never-worse");
        let unknown = compress(&reg, "nope run", &input, None);
        assert_eq!(unknown.output, input);
    }
    // Malformed TOML / regex soup: load never panics, always
    // fail-open passthrough or a usable registry.
    let soup = [
        "[",
        "]",
        "=",
        "'",
        "\"",
        "schema_version",
        "1",
        "[filters.x]",
        "match_command",
        "'^x('",
        "'(?P<'",
        "'[z-a]'",
        "strip_lines_matching",
        "['*']",
        "\n",
        "on_empty = 'x'",
        "head_lines = -1",
        "max_lines = 0",
    ];
    for _ in 0..2000 {
        let content = (0..usize::try_from(rng.next() % 12).unwrap_or_default())
            .map(|_| rng.pick(&soup))
            .collect::<Vec<_>>()
            .join(" ");
        let (reg, _warnings) = Registry::from_toml(&content, "fuzz");
        let outcome = compress(&reg, "x run", "raw\nlines", None);
        assert!(outcome.output.len() <= "raw\nlines".len());
    }
}
