use super::*;

fn text(v: Verdict) -> String {
    match v {
        Verdict::Transformed(s) => s,
        _ => panic!("expected transformed"),
    }
}

#[test]
fn log_dedup_byte_shape() {
    let logs = "2024-01-01 10:00:00 ERROR: Connection failed to /api/server\n2024-01-01 10:00:01 ERROR: Connection failed to /api/server\n2024-01-01 10:00:03 WARN: Retrying\n2024-01-01 10:00:04 INFO: Connected\n";
    let out = analyze_logs(logs);
    assert!(out.contains("[error] 2 errors (1 unique)"));
    assert!(out.contains("[×2]"));
    assert!(out.contains("[WARNINGS]"));
}

#[test]
fn json_compact_and_schema() {
    let raw = r#"{"name":"x","items":[1,2,3,4,5,6],"nested":{"a":true}}"#;
    let out = text(json(&[], raw));
    assert!(out.contains("items:"));
    assert!(out.contains("... +5 more]"));
    let schema = text(json(&["--keys-only".into()], raw));
    assert_eq!(schema, "{items:[int] (6),name:string,nested:{a:bool}}");
}

#[test]
fn env_categories_redacted() {
    let raw =
        "PATH=/usr/bin:/bin\nHOME=/home/u\nAWS_SECRET_ACCESS_KEY=shh\nEDITOR=vim\nRANDOM_X=1\n";
    let out = super::super::manifest::env(&[], raw);
    assert!(out.contains("PATH (2 entries):"));
    assert!(out.contains("[redacted]") && !out.contains("shh"));
    assert!(out.contains("Total: 5 vars"));
    assert!(!out.contains("RANDOM_X"));
}

#[test]
fn deps_and_summary() {
    let cargo = "[package]\nname = \"x\"\n[dependencies]\nserde = \"1.0\"\ntokio = { version = \"1\" }\n[dev-dependencies]\ncriterion = \"0.5\"\n";
    let out = text(super::super::manifest::deps(&["Cargo.toml".into()], cargo));
    assert!(out.contains("Dependencies (2):"));
    assert!(out.contains("serde (1.0)"));
    let summary = summarize("test result: ok. 10 passed; 0 failed\n", "cargo test");
    assert!(summary.contains("[ok] 10 passed"));
}
