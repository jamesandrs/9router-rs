use super::*;

fn home(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp"),
        PathBuf::from,
    );
    let dir = base.join(format!("9router-connect-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn args() -> ConnectArgs {
    ConnectArgs {
        api_key: Some("sk-test".to_string()),
        ..ConnectArgs::default()
    }
}

#[test]
fn claude_tiers_merge_and_preserve() {
    let home = home("claude");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude/settings.json"),
        r#"{"theme":"dark","env":{"ANTHROPIC_AUTH_TOKEN":"keep-me","OTHER":"x"}}"#,
    )
    .unwrap();
    let mut a = args();
    a.haiku = Some("kc/intellect".to_string());
    a.sonnet = Some("kr/claude-sonnet-4.5".to_string());
    a.opus = Some("agy/gemini-helium-high".to_string());
    let writes = plan(&home, "claude", &a).unwrap();
    let root: Value = serde_json::from_str(&writes[0].contents).unwrap();
    assert_eq!(root["theme"], "dark");
    assert_eq!(root["env"]["OTHER"], "x");
    assert_eq!(root["env"]["ANTHROPIC_AUTH_TOKEN"], "keep-me");
    assert_eq!(root["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:20128");
    assert_eq!(root["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "kc/intellect");
    assert_eq!(
        root["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"],
        "kr/claude-sonnet-4.5"
    );
    assert_eq!(
        root["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"],
        "agy/gemini-helium-high"
    );
    // Idempotent: planning over the written file changes nothing.
    std::fs::write(&writes[0].path, &writes[0].contents).unwrap();
    let again = plan(&home, "claude", &a).unwrap();
    assert_eq!(again[0].contents, writes[0].contents);
}

#[test]
fn codex_toml_preserves_and_is_idempotent() {
    let home = home("codex");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(
        home.join(".codex/config.toml"),
        "model = \"old\"\napproval_policy = \"never\"\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n",
    )
    .unwrap();
    let mut a = args();
    a.models = vec!["kr/claude-sonnet-4.5".to_string()];
    a.subagent_model = Some("kc/intellect".to_string());
    let writes = plan(&home, "codex", &a).unwrap();
    let text = &writes[0].contents;
    assert!(text.contains("approval_policy = \"never\""), "{text}");
    assert!(text.contains("trust_level = \"trusted\""), "{text}");
    assert!(text.contains("model_provider = \"9router\""), "{text}");
    assert!(text.contains("model = \"kr/claude-sonnet-4.5\""), "{text}");
    assert!(!text.contains("model = \"old\""), "{text}");
    assert!(text.contains("wire_api = \"responses\""), "{text}");
    assert!(
        text.contains("default_subagent_model = \"kc/intellect\""),
        "{text}"
    );
    std::fs::write(&writes[0].path, text).unwrap();
    let again = plan(&home, "codex", &a).unwrap();
    assert_eq!(again[0].contents, *text);
}

#[test]
fn pi_model_list_and_preserve_other_providers() {
    let home = home("pi");
    std::fs::create_dir_all(home.join(".pi/agent")).unwrap();
    std::fs::write(
        home.join(".pi/agent/models.json"),
        r#"{"providers":{"other":{"baseUrl":"http://x/v1"}}}"#,
    )
    .unwrap();
    let mut a = args();
    a.models = vec!["oc/a".to_string(), "kc/b".to_string()];
    let writes = plan(&home, "pi", &a).unwrap();
    let root: Value = serde_json::from_str(&writes[0].contents).unwrap();
    assert_eq!(root["providers"]["other"]["baseUrl"], "http://x/v1");
    assert_eq!(root["providers"]["9router"]["models"][1]["id"], "kc/b");
}

#[test]
fn omp_discovery_and_role_pins_back_off_unmanaged() {
    let home = home("omp");
    let mut a = args();
    a.smol_model = Some("kc/intellect".to_string());
    let writes = plan(&home, "omp", &a).unwrap();
    assert_eq!(writes.len(), 2);
    assert!(writes[0].contents.contains("type: openai-models-list"));
    assert!(writes[0].contents.contains("apiKey: NINEROUTER_API_KEY"));
    assert!(!writes[0].contents.contains("sk-test"));
    assert!(writes[1].contents.contains("smol: kc/intellect"));
    // Unmanaged modelRoles: roles skipped, models still written.
    std::fs::create_dir_all(home.join(".omp/agent")).unwrap();
    std::fs::write(
        home.join(".omp/agent/config.yml"),
        "modelRoles:\n  smol: mine\n",
    )
    .unwrap();
    let writes = plan(&home, "omp", &a).unwrap();
    assert_eq!(writes.len(), 1);
}

#[test]
fn opencode_small_explorer_in_models_map() {
    let home = home("opencode");
    let mut a = args();
    a.models = vec!["oc/big".to_string()];
    a.small_model = Some("kc/small".to_string());
    a.explorer_model = Some("agy/explore".to_string());
    let writes = plan(&home, "opencode", &a).unwrap();
    let root: Value = serde_json::from_str(&writes[0].contents).unwrap();
    let models = &root["provider"]["9router"]["models"];
    assert!(models.get("oc/big").is_some(), "{models}");
    assert!(models.get("kc/small").is_some(), "{models}");
    assert!(models.get("agy/explore").is_some(), "{models}");
    assert_eq!(root["small_model"], "9router/kc/small");
    assert_eq!(root["agent"]["explorer"]["model"], "9router/agy/explore");
}

#[cfg(unix)]
#[test]
fn write_preserves_mode_and_new_key_file_is_0600() {
    use std::os::unix::fs::PermissionsExt;
    let home = home("modes");
    let existing = home.join("existing.json");
    std::fs::write(&existing, "{}").unwrap();
    std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o640)).unwrap();
    write_file(&existing, "{\"k\":1}").unwrap();
    assert_eq!(
        std::fs::metadata(&existing).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let fresh = home.join("fresh.json");
    write_file(&fresh, "{}").unwrap();
    assert_eq!(
        std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn invalid_json_is_refused_not_clobbered() {
    let home = home("badjson");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(home.join(".claude/settings.json"), "{// comment\n}").unwrap();
    assert!(plan(&home, "claude", &args()).is_err());
}

#[test]
fn one_tool_required() {
    assert!(parse(&[]).is_err());
    assert!(parse(&["--pi".into(), "--omp".into()]).is_err());
    let parsed = parse(&[
        "--claude-code".into(),
        "--haiku".into(),
        "kc/intellect".into(),
    ])
    .unwrap();
    assert_eq!(parsed.tool, "claude");
    assert_eq!(parsed.haiku.as_deref(), Some("kc/intellect"));
}
