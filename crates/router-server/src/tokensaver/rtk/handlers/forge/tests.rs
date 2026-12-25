use super::*;

fn text(v: Verdict) -> String {
    match v {
        Verdict::Transformed(s) => s,
        _ => panic!("expected transformed"),
    }
}

#[test]
fn gh_pr_list_json_byte() {
    let json = r#"[{"number":42,"title":"Fix bug","state":"OPEN","author":{"login":"jayden"}}]"#;
    let (_, v) = handle("gh", &["pr".into(), "list".into()], json);
    assert_eq!(text(v), "Pull Requests\n  [open] #42 Fix bug (jayden)\n");
    let (_, v) = handle("gh", &["pr".into(), "list".into()], "[]");
    assert_eq!(text(v), "No Pull Requests\n");
}

#[test]
fn gh_pr_checks_and_view() {
    let checks = "build\tpass\t1m\thttps://x\ntest\tfail\t2m\thttps://y\n";
    let out = format_pr_checks(checks);
    assert!(out.contains("[ok] Passed: 1"));
    assert!(out.contains("Failed checks:"));
    let view = r#"{"number":7,"title":"T","state":"OPEN","author":{"login":"a"},"url":"u","mergeable":"MERGEABLE","body":"[![ci](b)](c)\n\nReal body"}"#;
    let (_, v) = handle("gh", &["pr".into(), "view".into(), "7".into()], view);
    let out = text(v);
    assert!(out.starts_with("[open] PR #7: T\n  a\n  OPEN | [ok]\n  u\n"));
    assert!(out.contains("Real body") && !out.contains("[![ci]"));
}

#[test]
fn glab_mr_and_ci() {
    let json = r#"[{"iid":3,"title":"Add","state":"opened","author":{"username":"harry"}}]"#;
    let (_, v) = handle("glab", &["mr".into(), "list".into()], json);
    assert_eq!(text(v), "Merge Requests\n  [open] !3 Add (harry)\n");
    let ci = r#"[{"id":9,"status":"failed","ref":"main"}]"#;
    let (_, v) = handle("glab", &["ci".into(), "list".into()], ci);
    assert_eq!(text(v), "Pipelines\n  [fail] #9 failed (main)\n");
}

#[test]
fn plain_table_capped_semantic() {
    let table: String = (0..25).fold(String::new(), |mut acc, i| {
        use std::fmt::Write as _;
        let _ = writeln!(acc, "{i}\tTitle {i}\tOPEN");
        acc
    });
    let (_, v) = handle("gh", &["issue".into(), "list".into()], &table);
    assert!(text(v).ends_with("  … +5 more"));
}
