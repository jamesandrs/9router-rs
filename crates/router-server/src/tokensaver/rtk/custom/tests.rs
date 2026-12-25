use super::*;
use crate::tokensaver::rtk::handlers::compress_with_handlers_disabled;
use std::collections::BTreeSet;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "9router-rtk-r8-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

const USER_TOML: &str = r#"
schema_version = 1

[filters.frobnicate]
description = "strip noise"
match_command = "^frobnicate\\b"
strip_lines_matching = ["^noise"]
max_lines = 5
"#;

fn write_user(data: &Path, body: &str) {
    let dir = data.join("rtk");
    std::fs::create_dir_all(&dir).expect("rtk dir");
    std::fs::write(dir.join("filters.toml"), body).expect("filters");
}

fn compress(state: &CustomState, command: &str, text: &str) -> String {
    compress_with_handlers_disabled(&state.registry, command, text, None, &BTreeSet::new()).output
}

#[test]
fn trust_lifecycle_untrusted_trusted_changed_revoke() {
    let data = temp_dir("lifecycle");
    let raw = Map::new();
    // Missing file: builtin-only, no warnings.
    let state = load(&data, &raw);
    assert_eq!(
        state.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Missing)
    );
    assert_eq!(compress(&state, "frobnicate x", "noise\na\n"), "noise\na\n");

    // Untrusted: listed with hash prefix, silently skipped.
    write_user(&data, USER_TOML);
    let state = load(&data, &raw);
    let user = state.source(SourceKind::User).expect("user");
    assert_eq!(user.status, SourceStatus::Untrusted);
    assert_eq!(user.filters.len(), 1);
    assert_eq!(user.filters[0].id, "user:frobnicate");
    assert_eq!(user.hash.as_ref().map(String::len), Some(64));
    assert_eq!(compress(&state, "frobnicate x", "noise\na\n"), "noise\na\n");

    // Trust pins the hash; transform applies, stats id
    // namespaced; trust store is 0600.
    let info = trust_action(&data, &raw, SourceKind::User, true).expect("trust");
    assert_eq!(info.status, SourceStatus::Trusted);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(data.join("rtk/trusted.json"))
            .expect("store")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let state = load(&data, &raw);
    let outcome = compress_with_handlers_disabled(
        &state.registry,
        "frobnicate x",
        "noise\na\nb\n",
        None,
        &BTreeSet::new(),
    );
    assert_eq!(outcome.output, "a\nb");
    assert_eq!(outcome.filter.as_deref(), Some("user:frobnicate"));

    // Enable map disables the namespaced id verbatim.
    let disabled: BTreeSet<String> = ["user:frobnicate".to_string()].into_iter().collect();
    let outcome = compress_with_handlers_disabled(
        &state.registry,
        "frobnicate x",
        "noise\na\n",
        None,
        &disabled,
    );
    assert_eq!(outcome.output, "noise\na\n");
    assert_eq!(
        outcome.passthrough,
        Some(crate::tokensaver::rtk::Passthrough::Disabled)
    );

    // Edit invalidates: changed, silently skipped again.
    write_user(&data, &format!("{USER_TOML}\n# edited\n"));
    let state = load(&data, &raw);
    assert_eq!(
        state.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Changed)
    );
    assert_eq!(compress(&state, "frobnicate x", "noise\na\n"), "noise\na\n");

    // Re-trust, then revoke returns to untrusted.
    trust_action(&data, &raw, SourceKind::User, true).expect("re-trust");
    let info = trust_action(&data, &raw, SourceKind::User, false).expect("revoke");
    assert_eq!(info.status, SourceStatus::Untrusted);
    assert_eq!(
        compress(&load(&data, &raw), "frobnicate x", "noise\na\n"),
        "noise\na\n"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn project_precedes_user_precedes_builtin() {
    let data = temp_dir("precedence");
    let raw: Map<String, Value> = serde_json::json!({
        PROJECT_PATH_KEY: "proj/.rtk/filters.toml"
    })
    .as_object()
    .expect("raw")
    .clone();
    // Same command in all three layers: make is a builtin
    // TOML filter; user and project shadow it.
    let make_toml = |marker: &str| {
        format!(
            "schema_version = 1\n\n[filters.make]\nmatch_command = \"^make\\\\b\"\n\
             strip_lines_matching = [\"^noise\"]\non_empty = \"{marker}\"\n"
        )
    };
    write_user(&data, &make_toml("user-make"));
    let proj = data.join("proj/.rtk");
    std::fs::create_dir_all(&proj).expect("proj");
    std::fs::write(proj.join("filters.toml"), make_toml("project-make")).expect("proj filters");

    // Neither trusted: builtin make still applies.
    let state = load(&data, &raw);
    assert_ne!(
        compress(&state, "make all", "noise aaaa\nnoise bbbb\n"),
        "user-make"
    );
    assert_ne!(
        compress(&state, "make all", "noise aaaa\nnoise bbbb\n"),
        "project-make"
    );
    // Shadow warnings surface on both sources.
    for kind in [SourceKind::Project, SourceKind::User] {
        let source = state.source(kind).expect("source");
        assert!(
            source.warnings.iter().any(|w| w.code == "shadow-builtin"),
            "{kind:?} {:?}",
            source.warnings
        );
    }

    trust_action(&data, &raw, SourceKind::User, true).expect("trust user");
    assert_eq!(
        compress(&load(&data, &raw), "make all", "noise aaaa\nnoise bbbb\n"),
        "user-make"
    );
    trust_action(&data, &raw, SourceKind::Project, true).expect("trust project");
    let state = load(&data, &raw);
    let outcome = compress_with_handlers_disabled(
        &state.registry,
        "make all",
        "noise aaaa\nnoise bbbb\n",
        None,
        &BTreeSet::new(),
    );
    assert_eq!(outcome.output, "project-make");
    assert_eq!(outcome.filter.as_deref(), Some("project:make"));
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn invalid_sources_skip_whole_and_never_echo_content() {
    let data = temp_dir("invalid");
    let raw = Map::new();
    for (body, code) in [
        ("schema_version = 2\n", "unsupported-schema"),
        ("not = [valid", "parse-error"),
        (
            "schema_version = 1\n[filters.x]\nmatch_command = 3\n",
            "parse-error",
        ),
    ] {
        write_user(&data, body);
        let state = load(&data, &raw);
        let user = state.source(SourceKind::User).expect("user");
        assert_eq!(user.status, SourceStatus::Invalid, "{body}");
        assert!(
            user.warnings.iter().any(|w| w.code == code),
            "{body} {:?}",
            user.warnings
        );
        // Trusting an invalid file is refused.
        assert!(trust_action(&data, &raw, SourceKind::User, true).is_err());
        // Builtin still works (fail-open).
        assert_ne!(compress(&state, "make all", "noise aaaa\nnoise bbbb\n"), "");
    }
    // Secret-looking content never rides warnings/JSON.
    write_user(
        &data,
        "schema_version = 1\n[filters.x]\nmatch_command = \"^x\"\nbogus_key = \"sk-secretvalue\"\n",
    );
    let state = load(&data, &raw);
    let json = state.source(SourceKind::User).expect("user").to_json();
    assert!(!json.to_string().contains("sk-secretvalue"), "{json}");

    // Oversize + too many filters.
    write_user(
        &data,
        &"x".repeat(usize::try_from(MAX_FILE_BYTES + 1).expect("fits")),
    );
    let state = load(&data, &raw);
    let user = state.source(SourceKind::User).expect("user");
    assert_eq!(user.status, SourceStatus::Invalid);
    assert!(user.warnings.iter().any(|w| w.code == "file-too-large"));
    let mut many = String::new();
    for i in 0..=MAX_FILTERS {
        use std::fmt::Write as _;
        let _ = writeln!(many, "[filters.f{i}]\nmatch_command = \"^f{i}\\\\b\"");
    }
    write_user(&data, &format!("schema_version = 1\n{many}"));
    let state = load(&data, &raw);
    let user = state.source(SourceKind::User).expect("user");
    assert!(user.warnings.iter().any(|w| w.code == "too-many-filters"));
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn per_filter_bounds_and_compile_warnings_drop_only_that_filter() {
    let data = temp_dir("bounds");
    let raw = Map::new();
    let long_pattern = "a".repeat(MAX_PATTERN_CHARS + 1);
    write_user(
        &data,
        &format!(
            "schema_version = 1\n\
             [filters.good]\nmatch_command = \"^good\\\\b\"\nstrip_lines_matching = [\"^noise\"]\n\
             [filters.toolong]\nmatch_command = \"^{long_pattern}\"\n\
             [filters.badregex]\nmatch_command = \"^bad(\"\n\
             [filters.unanchored]\nmatch_command = \"unanchored\"\n\
             [filters.gitshadow]\nmatch_command = \"^git\\\\b\"\n"
        ),
    );
    let state = load(&data, &raw);
    let user = state.source(SourceKind::User).expect("user");
    assert_eq!(user.status, SourceStatus::Untrusted);
    let codes: Vec<&str> = user.warnings.iter().map(|w| w.code).collect();
    assert!(codes.contains(&"bound-exceeded"), "{codes:?}");
    assert!(codes.contains(&"compile-error"), "{codes:?}");
    assert!(codes.contains(&"unanchored-match"), "{codes:?}");
    assert!(codes.contains(&"shadow-handler"), "{codes:?}");
    assert!(codes.contains(&"shadowed-reserved"), "{codes:?}");
    let names: Vec<&str> = user.filters.iter().map(|f| f.name.as_str()).collect();
    assert!(
        names.contains(&"good") && names.contains(&"gitshadow"),
        "{names:?}"
    );
    trust_action(&data, &raw, SourceKind::User, true).expect("trust");
    assert_eq!(compress(&load(&data, &raw), "good x", "noise\na\n"), "a");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn path_traversal_and_symlink_escape_rejected() {
    let data = temp_dir("paths");
    // Relative project path escaping the data dir.
    let raw: Map<String, Value> = serde_json::json!({
        PROJECT_PATH_KEY: "../outside/filters.toml"
    })
    .as_object()
    .expect("raw")
    .clone();
    let state = load(&data, &raw);
    let project = state.source(SourceKind::Project).expect("project");
    assert_eq!(project.status, SourceStatus::Invalid);
    assert!(
        project
            .warnings
            .iter()
            .any(|w| w.code == "path-escapes-data-dir")
    );
    // Non-filters.toml basename refused.
    let raw: Map<String, Value> = serde_json::json!({
        PROJECT_PATH_KEY: "/etc/passwd"
    })
    .as_object()
    .expect("raw")
    .clone();
    let state = load(&data, &raw);
    assert_eq!(
        state.source(SourceKind::Project).map(|s| s.status),
        Some(SourceStatus::Invalid)
    );

    // User symlink escaping <data_dir>/rtk.
    let outside = temp_dir("outside");
    std::fs::write(outside.join("filters.toml"), USER_TOML).expect("outside");
    std::fs::create_dir_all(data.join("rtk")).expect("rtk dir");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("filters.toml"), data.join("rtk/filters.toml"))
        .expect("symlink");
    let state = load(&data, &Map::new());
    let user = state.source(SourceKind::User).expect("user");
    assert_eq!(user.status, SourceStatus::Invalid);
    assert!(
        user.warnings.iter().any(|w| w.code == "path-escapes-root"),
        "{:?}",
        user.warnings
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn corrupt_trust_store_fails_open_to_builtin() {
    let data = temp_dir("corrupt");
    let raw = Map::new();
    write_user(&data, USER_TOML);
    trust_action(&data, &raw, SourceKind::User, true).expect("trust");
    std::fs::write(data.join("rtk/trusted.json"), "{corrupt").expect("corrupt");
    let state = load(&data, &raw);
    let user = state.source(SourceKind::User).expect("user");
    assert_eq!(user.status, SourceStatus::Untrusted);
    assert!(
        user.warnings
            .iter()
            .any(|w| w.code == "trust-store-corrupt")
    );
    assert_eq!(compress(&state, "frobnicate x", "noise\na\n"), "noise\na\n");
    // Doctor fragment names sources/status/warnings.
    let fragment = state.doctor_fragment();
    assert!(fragment.contains("user untrusted"), "{fragment}");
    assert!(fragment.contains("project missing"), "{fragment}");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn cached_load_sees_edit_after_stat_change() {
    let data = temp_dir("cache");
    let raw = Map::new();
    write_user(&data, USER_TOML);
    trust_action(&data, &raw, SourceKind::User, true).expect("trust");
    let first = load_cached(&data, &raw);
    assert_eq!(compress(&first, "frobnicate x", "noise\na\n"), "a");
    // Edit (length change) -> changed -> passthrough,
    // no restart needed.
    write_user(&data, &format!("{USER_TOML}\n# longer edit here\n"));
    let second = load_cached(&data, &raw);
    assert_eq!(
        second.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Changed)
    );
    assert_eq!(
        compress(&second, "frobnicate x", "noise\na\n"),
        "noise\na\n"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn device_batch_trust_then_bench_transforms() {
    // Exact device batch sequence (frob, no max_lines):
    // write -> bench untrusted -> trust -> bench must
    // transform -> edit -> changed -> re-trust + disable
    // -> disabled passthrough -> revoke -> verbatim.
    let data = temp_dir("device-batch");
    let raw = Map::new();
    write_user(
        &data,
        "schema_version = 1\n\n[filters.frob]\ndescription = \"strip noise\"\nmatch_command = \"^frob\\\\b\"\nstrip_lines_matching = [\"^noise\"]\n",
    );
    let sample = "noise\na\nnoise\nb\n";
    let bench = |disabled: &BTreeSet<String>| {
        let custom = load_fresh(&data, &raw);
        crate::tokensaver::rtk::rtk_test_custom(
            &serde_json::json!({"text": sample, "command": "frob x"}).to_string(),
            disabled,
            &custom.registry,
        )
        .1
    };
    let body = bench(&BTreeSet::new());
    assert_eq!(body["text"], sample, "untrusted verbatim: {body}");
    trust_action(&data, &raw, SourceKind::User, true).expect("trust");
    let body = bench(&BTreeSet::new());
    assert_eq!(body["text"], "a\nb", "trusted transforms: {body}");
    assert_eq!(body["source"], "user", "{body}");
    assert_eq!(body["matchedFilter"], "user:frob", "{body}");
    // Cached request path agrees immediately after trust.
    let cached = load_cached(&data, &raw);
    assert_eq!(compress(&cached, "frob x", sample), "a\nb");
    // Edit same length: changed, verbatim everywhere.
    let path = data.join("rtk/filters.toml");
    let edited = std::fs::read_to_string(&path)
        .expect("read")
        .replace("strip noise", "strip noisE");
    std::fs::write(&path, edited).expect("edit");
    let body = bench(&BTreeSet::new());
    assert_eq!(body["text"], sample, "changed verbatim: {body}");
    let cached = load_cached(&data, &raw);
    assert_eq!(
        cached.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Changed)
    );
    assert_eq!(compress(&cached, "frob x", sample), sample);
    // Re-trust + disable: disabled passthrough, not unknown.
    trust_action(&data, &raw, SourceKind::User, true).expect("re-trust");
    let disabled: BTreeSet<String> = ["user:frob".to_string()].into_iter().collect();
    let body = bench(&disabled);
    assert_eq!(body["text"], sample, "{body}");
    assert_eq!(body["passthrough"], "disabled", "{body}");
    // Revoke: verbatim, cached path too.
    trust_action(&data, &raw, SourceKind::User, false).expect("revoke");
    let body = bench(&BTreeSet::new());
    assert_eq!(body["text"], sample, "revoked verbatim: {body}");
    let cached = load_cached(&data, &raw);
    assert_eq!(compress(&cached, "frob x", sample), sample);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn cached_load_trust_revoke_same_length_invalidate() {
    // Device FAIL regression: trust/revoke rewrite
    // trusted.json at the same length, and a same-length
    // filter edit lands inside one coarse mtime tick.
    // The request-path cache must key on content, not
    // mtime+length, and trust actions invalidate it.
    let data = temp_dir("cache-trust");
    let raw = Map::new();
    write_user(
        &data,
        "schema_version = 1\n\n[filters.frob]\ndescription = \"strip noise\"\nmatch_command = \"^frob\\\\b\"\nstrip_lines_matching = [\"^noise\"]\n",
    );
    let sample = "noise\na\nnoise\nb\n";
    let cached = load_cached(&data, &raw);
    assert_eq!(compress(&cached, "frob x", sample), sample);
    trust_action(&data, &raw, SourceKind::User, true).expect("trust");
    let cached = load_cached(&data, &raw);
    assert_eq!(
        cached.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Trusted)
    );
    assert_eq!(compress(&cached, "frob x", sample), "a\nb");
    trust_action(&data, &raw, SourceKind::User, false).expect("revoke");
    let cached = load_cached(&data, &raw);
    assert_eq!(
        cached.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Untrusted)
    );
    assert_eq!(compress(&cached, "frob x", sample), sample);
    // Re-trust, then same-length edit: changed, skipped.
    trust_action(&data, &raw, SourceKind::User, true).expect("re-trust");
    let path = data.join("rtk/filters.toml");
    let edited = std::fs::read_to_string(&path)
        .expect("read")
        .replace("strip noise", "strip noisE");
    assert_eq!(
        edited.len(),
        usize::try_from(std::fs::metadata(&path).expect("meta").len()).expect("len")
    );
    std::fs::write(&path, edited).expect("edit");
    let cached = load_cached(&data, &raw);
    assert_eq!(
        cached.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Changed)
    );
    assert_eq!(compress(&cached, "frob x", sample), sample);
    // External same-length trust-store tamper also
    // invalidates: flip one pinned hex char.
    trust_action(&data, &raw, SourceKind::User, true).expect("trust edited");
    let store_path = data.join("rtk/trusted.json");
    let store = std::fs::read_to_string(&store_path).expect("store");
    let pos = store.find("\"user\":\"").expect("pin") + 8;
    let flipped = if store.as_bytes()[pos] == b'a' {
        "b"
    } else {
        "a"
    };
    let tampered = format!("{}{flipped}{}", &store[..pos], &store[pos + 1..]);
    assert_eq!(tampered.len(), store.len());
    std::fs::write(&store_path, tampered).expect("tamper");
    let cached = load_cached(&data, &raw);
    assert_eq!(
        cached.source(SourceKind::User).map(|s| s.status),
        Some(SourceStatus::Changed)
    );
    assert_eq!(compress(&cached, "frob x", sample), sample);
    let _ = std::fs::remove_dir_all(&data);
}
