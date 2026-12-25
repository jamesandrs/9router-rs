//! R9 expanded bounded deterministic fuzz: handlers,
//! TOML soup, custom-filter bounds/trust, and
//! integration command-extraction shapes. Invariants
//! everywhere: never panic, unknown/no-command
//! passthrough verbatim, never-worse (documented
//! redaction/marker slack only), transformed output
//! carries no planted secret, error diagnostics
//! survive. Counts are stated per test; seeds fixed.

use std::fmt::Write as _;
use std::path::PathBuf;

use router_translator::value::Value;
use serde_json::{Map, json};

use super::catalog::builtin;
use super::custom::{SourceKind, SourceStatus, load, trust_action};
use super::handlers::compress_with_handlers;
use super::integration::compress_messages;
use super::registry::Registry;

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
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n.max(1) as u64).unwrap_or_default()
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const SECRET: &str = "SECRETTOKEN1234567890";
const PIECES: &[&str] = &[
    "modified:   src/main.rs",
    "test result: ok. 15 passed; 0 failed",
    "FAILED tests/test_x.py::test_y - AssertionError",
    "error[E0308]: mismatched types",
    "  --> src/lib.rs:10:5",
    "warning: unused variable",
    "On branch main",
    "nothing to commit, working tree clean",
    "Authorization: Bearer SECRETTOKEN1234567890",
    "api_key=SECRETTOKEN1234567890",
    "https://user:SECRETTOKEN1234567890@example.com/x",
    "\u{1b}[31mred\u{1b}[0m plain",
    "привет мир ✓ тест",
    "🎉 emoji line with\ttabs",
    "",
    "   ",
    "noise noise noise",
    "{\"json\": [1, 2, 3], \"ok\": true}",
    "total 128",
    "-rw-r--r-- 1 user staff 4096 Jan  1 00:00 file.txt",
    "src/main.rs:42:    let x = compute();",
    "=== 15 passed in 0.42s ===",
    "npm WARN deprecated foo@1.0.0",
    "a",
];

fn random_output(rng: &mut Rng, max_lines: usize) -> String {
    let lines = rng.below(max_lines);
    let mut out = String::new();
    for _ in 0..lines {
        out.push_str(rng.pick(PIECES));
        out.push('\n');
    }
    out
}

/// 6,000 handler cases: claimed + TOML + unknown +
/// garbage commands over random output shapes.
#[test]
fn fuzz_handlers_never_panic_never_worse_secret_free() {
    let commands = [
        "git status",
        "git log --oneline -20",
        "git diff HEAD",
        "cargo test",
        "cargo build --release",
        "cargo clippy",
        "pytest -q",
        "ruff check .",
        "grep -rn TODO src",
        "rg pattern",
        "find . -name '*.rs'",
        "ls -la",
        "tree",
        "cat src/main.rs",
        "wc -l src/main.rs",
        "npm install",
        "pnpm install",
        "pip list",
        "docker ps",
        "kubectl get pods",
        "curl -i https://example.com",
        "aws sts get-caller-identity",
        "make",
        "terraform plan",
        "frobnicate --all",
        "totally-unknown-cmd x y",
        "",
        "   ",
        "git status | head -5",
        "git log $(date)",
        "grep 'unclosed",
        "FOO=1 /usr/bin/git status",
        "env",
        "json",
        "summary",
        "err",
        "smart",
    ];
    let mut rng = Rng(0x51ab_3f9d_77c2_0001);
    let mut transformed = 0usize;
    for case in 0..6000 {
        let command = rng.pick(&commands);
        let stdout = random_output(&mut rng, 40);
        let stderr = if rng.below(3) == 0 {
            random_output(&mut rng, 5)
        } else {
            String::new()
        };
        let outcome = compress_with_handlers(
            builtin(),
            command,
            &stdout,
            (!stderr.is_empty()).then_some(stderr.as_str()),
        );
        let total = stdout.len() + stderr.len();
        // Never-worse: +1 separator newline, +32/planted
        // secret for redaction lengthening (documented).
        let secrets = stdout.matches(SECRET).count() + stderr.matches(SECRET).count();
        assert!(
            outcome.output.len() <= total + 1 + 32 * secrets,
            "case {case} {command:?}: {} > {total}",
            outcome.output.len()
        );
        if outcome.passthrough.is_none() {
            transformed += 1;
            assert!(
                !outcome.output.contains(SECRET),
                "case {case} {command:?} leaked secret at {:?}: {:?}",
                outcome.output.find(SECRET),
                outcome.output
            );
        }
        if command.starts_with("frobnicate") || command.starts_with("totally-unknown") {
            assert!(
                outcome.passthrough.is_some(),
                "unknown must pass: {command:?}"
            );
            assert!(outcome.output.starts_with(&stdout), "unknown verbatim");
        }
    }
    assert!(
        transformed > 100,
        "fuzz must exercise transforms: {transformed}"
    );
}

/// 4,000 TOML-soup loads + applies: malformed schema,
/// regex, unicode, huge lines. Load warn-skips; apply
/// never panics and stays never-worse through compress.
#[test]
fn fuzz_toml_soup_unicode_huge_lines() {
    let soup = [
        "schema_version = 1",
        "schema_version = 2",
        "schema_version = 'x'",
        "[filters.demo]",
        "[filters.]",
        "match_command = '^demo\\b'",
        "match_command = 'demo'",
        "match_command = '^demo('",
        "match_command = '^(?i)demo|other'",
        "exclude_command = '^demo skip'",
        "strip_ansi = true",
        "strip_lines_matching = ['^noise', '[z-a]']",
        "keep_lines_matching = ['error']",
        "replace = [{ pattern = '(\\d+)', replacement = '[$1]' }]",
        "match_output = [{ pattern = 'DONE', message = 'done', unless = 'error' }]",
        "truncate_lines_at = 3",
        "truncate_lines_at = 0",
        "head_lines = 2",
        "tail_lines = 2",
        "max_lines = 4",
        "max_lines = -1",
        "on_empty = 'demo: empty'",
        "filter_stderr = true",
        "unknown_field = 1",
        "привет = 'мир'",
        "[[tests.demo]]",
        "input = 'x'",
        "expected = 'y'",
        "[",
        "]",
        "=",
        "'",
        "\"",
        "\\u{1b}[31m",
    ];
    let huge = "x".repeat(200_000);
    let mut rng = Rng(0x51ab_3f9d_77c2_0002);
    for case in 0..4000 {
        let content = (0..rng.below(14))
            .map(|_| rng.pick(&soup))
            .collect::<Vec<_>>()
            .join("\n");
        let (registry, _warnings) = Registry::from_toml(&content, "fuzz-r9");
        let stdout = if case % 500 == 0 {
            format!("noise\n{huge}\nerror: keep me\n")
        } else {
            random_output(&mut rng, 25)
        };
        let outcome = super::compress(&registry, "demo run", &stdout, None);
        let secrets = stdout.matches(SECRET).count();
        assert!(
            outcome.output.len() <= stdout.len() + 1 + 32 * secrets,
            "case {case} never-worse"
        );
        let unknown = super::compress(&registry, "nope run", &stdout, None);
        assert_eq!(unknown.output, stdout, "case {case} unknown verbatim");
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "9router-rtk-r9-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(dir.join("rtk")).expect("temp dir");
    dir
}

/// 600 custom-source cases: random TOML soup, oversize
/// files, trust/revoke churn. Untrusted/invalid never
/// transforms; trusted never panics or worsens.
#[test]
fn fuzz_custom_bounds_trust_churn() {
    let data = temp_dir("custom");
    let raw = Map::new();
    let path = data.join("rtk/filters.toml");
    let fragments = [
        "schema_version = 1\n",
        "[filters.frob]\nmatch_command = '^frob\\b'\nstrip_lines_matching = ['^noise']\n",
        "[filters.frob]\nmatch_command = 'frob'\n",
        "[filters.frob]\nmatch_command = '^frob('\n",
        "garbage = [\n",
        "[filters.big]\nmatch_command = '^big\\b'\nmax_lines = 999999999\n",
        "[filters.many]\nmatch_command = '^many\\b'\nstrip_lines_matching = ['a','b','c']\n",
    ];
    let mut rng = Rng(0x51ab_3f9d_77c2_0003);
    for case in 0..600 {
        let mut content = String::new();
        for _ in 0..rng.below(4) {
            content.push_str(rng.pick(&fragments));
        }
        if case % 200 == 199 {
            content.push_str(&"#".repeat(300 * 1024)); // > 256KiB bound
        }
        std::fs::write(&path, &content).expect("write filters");
        let state = load(&data, &raw);
        let user = state.source(SourceKind::User).expect("user source");
        assert!(matches!(
            user.status,
            SourceStatus::Untrusted
                | SourceStatus::Trusted
                | SourceStatus::Changed
                | SourceStatus::Invalid
        ));
        let text = "noise\na\nnoise\nb\n";
        let before = compress_with_handlers(&state.registry, "frob x", text, None);
        if user.status != SourceStatus::Trusted {
            assert_eq!(
                before.output, text,
                "case {case} untrusted must not transform"
            );
        }
        // Trust/revoke churn never panics; invalid/missing
        // trust is a clean error, not a state corruption.
        let _ = trust_action(&data, &raw, SourceKind::User, rng.below(2) == 0);
        let state = load(&data, &raw);
        let after = compress_with_handlers(&state.registry, "frob x", text, None);
        assert!(after.output.len() <= text.len(), "case {case} never-worse");
        assert!(
            after.output.contains('a') && after.output.contains('b'),
            "case {case} content preserved: {:?}",
            after.output
        );
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// 3,000 integration shapes: chat/Responses/Anthropic
/// tool results with random argument encodings, ids,
/// protected/error markers. No-command and protected/
/// error results stay verbatim; body shape preserved.
#[test]
fn fuzz_integration_extraction_shapes() {
    let tools = [
        "bash",
        "exec",
        "read",
        "grep",
        "edit",
        "shell",
        "run_command",
    ];
    let arg_forms = [
        json!({"command": "cargo test"}),
        json!({"cmd": "git status"}),
        json!({"script": "ls -la"}),
        json!({"CommandLine": "make"}),
        json!({"command": ["cargo", "test"]}),
        json!({"input": {"command": "pytest -q"}}),
        json!({"command": 42}),
        json!({"command": null}),
        json!({}),
        json!({"unrelated": "cargo test"}),
    ];
    let mut rng = Rng(0x51ab_3f9d_77c2_0004);
    for case in 0..3000 {
        let tool = rng.pick(&tools);
        let args = &arg_forms[rng.below(arg_forms.len())];
        let content = random_output(&mut rng, 30);
        let matching_id = rng.below(4) != 0;
        let result_id = if matching_id { "call_1" } else { "call_other" };
        let body = match rng.below(3) {
            0 => json!({"messages": [
                {"role": "assistant", "tool_calls": [{"id": "call_1", "type": "function",
                    "function": {"name": tool, "arguments": args.to_string()}}]},
                {"role": "tool", "tool_call_id": result_id, "content": content},
            ]}),
            1 => json!({"input": [
                {"type": "function_call", "call_id": "call_1", "name": tool,
                 "arguments": args.to_string()},
                {"type": "function_call_output", "call_id": result_id, "output": content},
            ]}),
            _ => json!({"messages": [
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "call_1", "name": tool, "input": args}]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": result_id, "content": content}]},
            ]}),
        };
        let value = Value::parse(&body.to_string()).expect("body parses");
        let outcome = compress_messages(&value);
        // Shape preserved: same top-level key, same item count.
        let key = if value.get("messages").is_some() {
            "messages"
        } else {
            "input"
        };
        let before = value.get(key).and_then(|v| match v {
            Value::Array(items) => Some(items.len()),
            _ => None,
        });
        let after = outcome.body.get(key).and_then(|v| match v {
            Value::Array(items) => Some(items.len()),
            _ => None,
        });
        assert_eq!(before, after, "case {case} shape");
        assert!(outcome.tokens_saved >= 0, "case {case} stats");
        if !matching_id || ["read", "grep", "edit"].contains(&tool) {
            assert!(!outcome.changed, "case {case} protected/unmatched verbatim");
            assert_eq!(outcome.body, value, "case {case} body identical");
        }
    }
}

/// Error diagnostics survive check-family compaction:
/// every planted failure header + location is present
/// in transformed output (never-hide invariant).
#[test]
fn fuzz_check_failures_never_hidden() {
    let mut rng = Rng(0x51ab_3f9d_77c2_0005);
    for case in 0..500 {
        let failures = 1 + rng.below(20);
        let mut stdout = String::from("running tests\n");
        let mut headers = Vec::new();
        for i in 0..failures {
            let header = format!("tests/test_mod{i}.py::test_case{i}");
            stdout.push_str("FAILED ");
            stdout.push_str(&header);
            stdout.push_str(" - AssertionError: boom\n");
            let _ = writeln!(stdout, "tests/test_mod{i}.py:{}: AssertionError", 10 + i);
            headers.push(header);
            for _ in 0..rng.below(6) {
                stdout.push_str(rng.pick(PIECES));
                stdout.push('\n');
            }
        }
        let _ = writeln!(stdout, "=== {failures} failed in 1.00s ===");
        let outcome = compress_with_handlers(builtin(), "pytest -q", &stdout, None);
        if outcome.passthrough.is_none() {
            for header in &headers {
                assert!(
                    outcome.output.contains(header.as_str()),
                    "case {case} hid {header}: {:?}",
                    outcome.output
                );
            }
        }
    }
}
