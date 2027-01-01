//! `9router-rs connect --<tool>`: write/merge one client's config so it
//! points at this gateway. Shapes ported from 9router-go
//! `internal/clientconfig` (paths + provider objects); the omp discovery
//! block keeps this repo's device-verified `openai-models-list` form.
//!
//! Model slots are per tool, never a single simplification where the
//! client has tiers/roles: Claude Code haiku/sonnet/opus/fable tiers,
//! Codex model + subagent, OpenCode model/small/explorer, Cline
//! act/plan, Pi/Crush model lists, omp default/smol/slow roles (omp
//! itself discovers models; roles are optional pins).
//!
//! Preserve-existing rules: JSON configs are merged key-by-key (other
//! providers/settings survive; comments/formatting do not — an
//! unparseable file is refused, never clobbered), TOML/YAML managed
//! blocks are replaced in place, an unmanaged user-defined 9router
//! provider in omp models.yml / config.yml roles backs off. Re-running
//! is idempotent. `--dry-run` prints the plan (key redacted) and
//! writes nothing.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

const BEGIN: &str = "# BEGIN 9router-rs managed";
const END: &str = "# END 9router-rs managed";
const DEFAULT_MODEL: &str = "kr/claude-sonnet-4.5";

#[derive(Debug, Default)]
pub struct ConnectArgs {
    pub tool: String,
    pub dry_run: bool,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub models: Vec<String>,
    pub haiku: Option<String>,
    pub sonnet: Option<String>,
    pub opus: Option<String>,
    pub fable: Option<String>,
    pub subagent_model: Option<String>,
    pub small_model: Option<String>,
    pub explorer_model: Option<String>,
    pub plan_model: Option<String>,
    pub default_model: Option<String>,
    pub smol_model: Option<String>,
    pub slow_model: Option<String>,
}

const TOOLS: &[(&str, &str)] = &[
    ("--claude-code", "claude"),
    ("--claude", "claude"),
    ("--codex", "codex"),
    ("--opencode", "opencode"),
    ("--droid", "droid"),
    ("--crush", "crush"),
    ("--kilo", "kilo"),
    ("--kilocode", "kilo"),
    ("--cline", "cline"),
    ("--pi", "pi"),
    ("--omp", "omp"),
];

/// Parse `connect` arguments. Manual because the tool is a
/// `--<tool>` flag (like `--omp` always was), one per run.
pub fn parse(raw: &[String]) -> anyhow::Result<ConnectArgs> {
    let mut args = ConnectArgs::default();
    let mut iter = raw.iter();
    while let Some(arg) = iter.next() {
        if let Some((_, tool)) = TOOLS.iter().find(|(flag, _)| flag == arg) {
            if !args.tool.is_empty() && args.tool != *tool {
                anyhow::bail!(
                    "connect takes one tool at a time, got {} and {tool}",
                    args.tool
                );
            }
            args.tool = (*tool).to_string();
            continue;
        }
        let mut value = |name: &str| -> anyhow::Result<String> {
            iter.next()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("{name} needs a value"))
        };
        match arg.as_str() {
            "--dry-run" => args.dry_run = true,
            "--base-url" => args.base_url = Some(value(arg)?),
            "--api-key" => args.api_key = Some(value(arg)?),
            "--model" => args.models.push(value(arg)?),
            "--haiku" => args.haiku = Some(value(arg)?),
            "--sonnet" => args.sonnet = Some(value(arg)?),
            "--opus" => args.opus = Some(value(arg)?),
            "--fable" => args.fable = Some(value(arg)?),
            "--subagent-model" => args.subagent_model = Some(value(arg)?),
            "--small-model" => args.small_model = Some(value(arg)?),
            "--explorer-model" => args.explorer_model = Some(value(arg)?),
            "--plan-model" => args.plan_model = Some(value(arg)?),
            "--default-model" => args.default_model = Some(value(arg)?),
            "--smol-model" => args.smol_model = Some(value(arg)?),
            "--slow-model" => args.slow_model = Some(value(arg)?),
            "--help" | "-h" => anyhow::bail!(
                "usage: 9router-rs connect --<tool> (claude-code|codex|opencode|droid|crush|kilo|cline|pi|omp) [--model <id>] [--haiku|--sonnet|--opus|--fable <id>] [--subagent-model|--small-model|--explorer-model|--plan-model <id>] [--default-model|--smol-model|--slow-model <id>] [--base-url <url>] [--api-key <key>] [--dry-run]"
            ),
            other => anyhow::bail!("unknown connect argument {other} (try --help)"),
        }
    }
    if args.tool.is_empty() {
        anyhow::bail!(
            "usage: 9router-rs connect --<tool> (claude-code|codex|opencode|droid|crush|kilo|cline|pi|omp) [--model <id>] [--dry-run]"
        );
    }
    Ok(args)
}

impl ConnectArgs {
    fn origin(&self) -> String {
        let raw = self
            .base_url
            .clone()
            .unwrap_or_else(|| "http://127.0.0.1:20128".to_string());
        let trimmed = raw.trim().trim_end_matches('/');
        trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_string()
    }

    fn key(&self) -> String {
        self.api_key
            .clone()
            .or_else(|| std::env::var("NINEROUTER_API_KEY").ok())
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    fn model_or_default(&self) -> String {
        self.models
            .first()
            .cloned()
            .unwrap_or_else(|| DEFAULT_MODEL.to_string())
    }

    fn model_list(&self) -> Vec<String> {
        if self.models.is_empty() {
            vec![DEFAULT_MODEL.to_string()]
        } else {
            self.models.clone()
        }
    }
}

struct FileWrite {
    path: PathBuf,
    contents: String,
}

pub fn run(args: &ConnectArgs) -> anyhow::Result<()> {
    let tool = args.tool.as_str();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("HOME not set"))?;
    let writes = plan(&home, tool, args)?;
    let key = args.key();
    for write in &writes {
        if args.dry_run {
            let shown = if key.is_empty() {
                write.contents.clone()
            } else {
                write.contents.replace(&key, "<redacted>")
            };
            crate::out_line(format_args!(
                "[dry-run] would write {}:\n{shown}",
                write.path.display()
            ))?;
        } else {
            write_file(&write.path, &write.contents)?;
            crate::out_line(format_args!("{tool} connected: {}", write.path.display()))?;
        }
    }
    if tool == "omp" && !args.dry_run {
        crate::out_line(format_args!("run: omp models refresh 9router"))?;
    }
    Ok(())
}

/// Atomic write preserving existing mode; new files (they carry API
/// keys) are 0600 on unix, never umask-default world-readable.
fn write_file(path: &Path, contents: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let existing_mode = std::fs::metadata(path).ok().map(|m| m.permissions());
    let tmp = path.with_extension("9router-tmp");
    {
        use std::io::Write as _;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&tmp)?.write_all(contents.as_bytes())?;
    }
    if let Some(mode) = existing_mode {
        std::fs::set_permissions(&tmp, mode)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn plan(home: &Path, tool: &str, args: &ConnectArgs) -> anyhow::Result<Vec<FileWrite>> {
    let origin = args.origin();
    let v1 = format!("{origin}/v1");
    let key = args.key();
    match tool {
        "claude" => Ok(vec![FileWrite {
            path: home.join(".claude/settings.json"),
            contents: claude_settings(home, args, &origin, &key)?,
        }]),
        "codex" => Ok(vec![FileWrite {
            path: home.join(".codex/config.toml"),
            contents: codex_config(home, args, &v1, &key),
        }]),
        "omp" => omp_writes(home, args, &v1, &key),
        _ => json_tool_writes(home, tool, args, &origin, &v1, &key),
    }
}

fn json_tool_writes(
    home: &Path,
    tool: &str,
    args: &ConnectArgs,
    origin: &str,
    v1: &str,
    key: &str,
) -> anyhow::Result<Vec<FileWrite>> {
    match tool {
        "opencode" => opencode_writes(home, args, v1, key),
        "droid" => {
            let path = home.join(".factory/settings.json");
            let mut root = read_json(&path)?;
            let mut models: Vec<Value> = root
                .get("customModels")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|entry| entry.get("id").and_then(Value::as_str) != Some("9router"))
                .collect();
            models.insert(
                0,
                json!({
                    "id": "9router",
                    "model": args.model_or_default(),
                    "index": 0,
                    "baseUrl": v1,
                    "apiKey": key,
                    "displayName": "9Router",
                    "maxOutputTokens": 16_384,
                    "noImageSupport": false,
                    "provider": "openai",
                }),
            );
            for (index, entry) in models.iter_mut().enumerate() {
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("index".to_string(), json!(index));
                }
            }
            set_path(&mut root, &["customModels"], Value::Array(models));
            Ok(vec![FileWrite {
                path,
                contents: render_json(&root),
            }])
        }
        "crush" => {
            let path = config_home(home).join("crush/crush.json");
            let mut root = read_json(&path)?;
            let models: Vec<Value> = args
                .model_list()
                .iter()
                .map(|id| json!({"id": id, "name": id, "context_window": 128_000}))
                .collect();
            set_path(
                &mut root,
                &["providers", "9router"],
                json!({"type": "openai-compat", "base_url": v1, "api_key": key, "models": models}),
            );
            Ok(vec![FileWrite {
                path,
                contents: render_json(&root),
            }])
        }
        "kilo" => {
            let path = home.join(".local/share/kilo/auth.json");
            let mut root = read_json(&path)?;
            set_path(
                &mut root,
                &["auth", "openai-compatible"],
                json!({"type": "api-key", "apiKey": key, "baseUrl": v1, "model": args.model_or_default()}),
            );
            Ok(vec![FileWrite {
                path,
                contents: render_json(&root),
            }])
        }
        "cline" => cline_writes(home, args, origin, key),
        "pi" => pi_writes(home, args, v1, key),
        _ => anyhow::bail!("unknown tool {tool}"),
    }
}
fn opencode_writes(
    home: &Path,
    args: &ConnectArgs,
    v1: &str,
    key: &str,
) -> anyhow::Result<Vec<FileWrite>> {
    let path = config_home(home).join("opencode/opencode.json");
    let mut root = read_json(&path)?;
    let model = args.model_or_default();
    let bare = model.strip_prefix("9router/").unwrap_or(&model).to_string();
    // Every slot id must exist in provider models map, else OpenCode
    // cannot resolve small_model / agent.explorer.model.
    let mut models = Map::new();
    for id in std::iter::once(&bare)
        .chain(args.small_model.iter())
        .chain(args.explorer_model.iter())
    {
        let id = id.strip_prefix("9router/").unwrap_or(id);
        models.insert(id.to_string(), json!({"name": id}));
    }
    set_path(
        &mut root,
        &["provider", "9router"],
        json!({
            "npm": "@ai-sdk/openai-compatible",
            "options": {"baseURL": v1.to_string(), "apiKey": key.to_string()},
            "models": Value::Object(models),
        }),
    );
    set_path(&mut root, &["model"], json!(format!("9router/{bare}")));
    if let Some(small) = &args.small_model {
        set_path(
            &mut root,
            &["small_model"],
            json!(format!(
                "9router/{}",
                small.strip_prefix("9router/").unwrap_or(small)
            )),
        );
    }
    if let Some(explorer) = &args.explorer_model {
        set_path(
            &mut root,
            &["agent", "explorer", "model"],
            json!(format!(
                "9router/{}",
                explorer.strip_prefix("9router/").unwrap_or(explorer)
            )),
        );
    }
    Ok(vec![FileWrite {
        path,
        contents: render_json(&root),
    }])
}

fn pi_writes(
    home: &Path,
    args: &ConnectArgs,
    v1: &str,
    key: &str,
) -> anyhow::Result<Vec<FileWrite>> {
    let preferred = home.join(".pi/agent/models.json");
    let legacy = home.join(".pi/models.json");
    let path = if !preferred.exists() && legacy.exists() {
        legacy
    } else {
        preferred
    };
    let mut root = read_json(&path)?;
    let models: Vec<Value> = args
        .model_list()
        .iter()
        .map(|id| json!({"id": id, "name": id, "contextWindow": 128_000, "maxTokens": 16_384}))
        .collect();
    // Merge into providers.9router: user fields on the entry survive.
    set_path(
        &mut root,
        &["providers", "9router", "baseUrl"],
        json!(v1.to_string()),
    );
    set_path(
        &mut root,
        &["providers", "9router", "apiKey"],
        json!(key.to_string()),
    );
    set_path(
        &mut root,
        &["providers", "9router", "api"],
        json!("openai-completions"),
    );
    set_path(
        &mut root,
        &["providers", "9router", "models"],
        Value::Array(models),
    );
    Ok(vec![FileWrite {
        path,
        contents: render_json(&root),
    }])
}
fn cline_writes(
    home: &Path,
    args: &ConnectArgs,
    origin: &str,
    key: &str,
) -> anyhow::Result<Vec<FileWrite>> {
    let dir = home.join(".cline/data");
    let state_path = dir.join("globalState.json");
    let mut state = read_json(&state_path)?;
    // Cline takes the bare origin, not /v1 (9router-go matrix §3.7).
    set_path(&mut state, &["actModeApiProvider"], json!("openai"));
    set_path(&mut state, &["planModeApiProvider"], json!("openai"));
    set_path(&mut state, &["openAiBaseUrl"], json!(origin.to_string()));
    set_path(
        &mut state,
        &["openAiModelId"],
        json!(args.model_or_default()),
    );
    set_path(
        &mut state,
        &["planModeOpenAiModelId"],
        json!(
            args.plan_model
                .clone()
                .unwrap_or_else(|| args.model_or_default())
        ),
    );
    let secrets_path = dir.join("secrets.json");
    let mut secrets = read_json(&secrets_path)?;
    set_path(&mut secrets, &["openAiApiKey"], json!(key.to_string()));
    Ok(vec![
        FileWrite {
            path: state_path,
            contents: render_json(&state),
        },
        FileWrite {
            path: secrets_path,
            contents: render_json(&secrets),
        },
    ])
}
fn config_home(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
}

fn read_json(path: &Path) -> anyhow::Result<Value> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Value::Object(Map::new()));
        }
        Err(error) => return Err(error.into()),
    };
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        anyhow::anyhow!(
            "{} is not plain JSON ({error}); leaving it untouched — merge the 9router entry manually",
            path.display()
        )
    })?;
    if value.is_object() {
        Ok(value)
    } else {
        anyhow::bail!(
            "{} root is not a JSON object; leaving it untouched",
            path.display()
        )
    }
}

fn render_json(root: &Value) -> String {
    let mut text = serde_json::to_string_pretty(root).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

fn set_path(root: &mut Value, path: &[&str], value: Value) {
    let mut cursor = root;
    for key in &path[..path.len() - 1] {
        if !cursor.get(key).is_some_and(Value::is_object)
            && let Some(obj) = cursor.as_object_mut()
        {
            obj.insert((*key).to_string(), Value::Object(Map::new()));
        }
        cursor = match cursor.get_mut(key) {
            Some(next) => next,
            None => return,
        };
    }
    if let Some(obj) = cursor.as_object_mut() {
        obj.insert(path[path.len() - 1].to_string(), value);
    }
}

fn claude_settings(
    home: &Path,
    args: &ConnectArgs,
    origin: &str,
    key: &str,
) -> anyhow::Result<String> {
    let path = home.join(".claude/settings.json");
    let mut root = read_json(&path)?;
    // Claude Code appends /v1/messages itself: bare origin, not /v1.
    set_path(&mut root, &["env", "ANTHROPIC_BASE_URL"], json!(origin));
    // Never clobber an existing token (9router-go claude adapter rule).
    let existing_token = root
        .pointer("/env/ANTHROPIC_AUTH_TOKEN")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if existing_token.is_empty() && !key.is_empty() {
        set_path(&mut root, &["env", "ANTHROPIC_AUTH_TOKEN"], json!(key));
    }
    for (tier, value) in [
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", &args.haiku),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", &args.sonnet),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", &args.opus),
        ("ANTHROPIC_DEFAULT_FABLE_MODEL", &args.fable),
    ] {
        if let Some(model) = value {
            set_path(&mut root, &["env", tier], json!(model));
        }
    }
    if let Some(model) = args.models.first() {
        set_path(&mut root, &["model"], json!(model));
    }
    set_path(&mut root, &["hasCompletedOnboarding"], json!(true));
    Ok(render_json(&root))
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Replace a top-level `key = ...` line (before the first table header),
/// or insert it at the top when absent.
fn toml_set_top_level(text: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {}", toml_string(value));
    let mut out: Vec<String> = Vec::new();
    let mut done = false;
    let mut in_table = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with('[') {
            in_table = true;
        }
        if !in_table
            && !done
            && trimmed
                .strip_prefix(key)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        {
            out.push(line.clone());
            done = true;
        } else {
            out.push(raw.to_string());
        }
    }
    if !done {
        out.insert(0, line);
    }
    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Remove one `[table]` section (header through the next header).
fn toml_remove_table(text: &str, table: &str) -> String {
    let header = format!("[{table}]");
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') {
            skipping = trimmed == header;
        }
        if !skipping {
            out.push(raw);
        }
    }
    let mut joined = out.join("\n");
    if !joined.is_empty() && !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn codex_config(home: &Path, args: &ConnectArgs, v1: &str, key: &str) -> String {
    let path = home.join(".codex/config.toml");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    // Drop our previous managed block, then any unmanaged provider table
    // of the same name (it is the entry this command owns).
    let mut text = strip_managed_block(&existing);
    text = toml_remove_table(&text, "model_providers.9router");
    text = toml_remove_table(&text, "model_providers.9router.http_headers");
    text = toml_set_top_level(&text, "model_provider", "9router");
    if let Some(model) = args.models.first() {
        text = toml_set_top_level(&text, "model", model);
    }
    let mut block = format!(
        "{BEGIN}\n[model_providers.9router]\nname = \"9Router\"\nbase_url = {}\nwire_api = \"responses\"\n",
        toml_string(v1)
    );
    if !key.is_empty() {
        use std::fmt::Write as _;
        let _ = writeln!(
            block,
            "[model_providers.9router.http_headers]\nAuthorization = {}",
            toml_string(&format!("Bearer {key}"))
        );
    }
    if let Some(subagent) = &args.subagent_model {
        if text.lines().any(|line| line.trim() == "[agents]") {
            text = toml_set_in_table(&text, "agents", "default_subagent_model", subagent);
        } else {
            use std::fmt::Write as _;
            let _ = writeln!(
                block,
                "[agents]\ndefault_subagent_model = {}",
                toml_string(subagent)
            );
        }
    }
    block.push_str(END);
    block.push('\n');
    if text.trim().is_empty() {
        block
    } else {
        format!("{}\n{block}", text.trim_end())
    }
}

/// Set `key` inside an existing `[table]` section.
fn toml_set_in_table(text: &str, table: &str, key: &str, value: &str) -> String {
    let header = format!("[{table}]");
    let line = format!("{key} = {}", toml_string(value));
    let mut out: Vec<String> = Vec::new();
    let mut in_table = false;
    let mut done = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') {
            if in_table && !done {
                out.push(line.clone());
                done = true;
            }
            in_table = trimmed == header;
        }
        if in_table
            && !done
            && trimmed
                .strip_prefix(key)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        {
            out.push(line.clone());
            done = true;
        } else {
            out.push(raw.to_string());
        }
    }
    if in_table && !done {
        out.push(line);
    }
    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn strip_managed_block(text: &str) -> String {
    match (text.find(BEGIN), text.find(END)) {
        (Some(start), Some(end)) if end > start => {
            let mut next = String::with_capacity(text.len());
            next.push_str(&text[..start]);
            next.push_str(text[end + END.len()..].trim_start_matches('\n'));
            next
        }
        _ => text.to_string(),
    }
}

fn upsert_managed_block(existing: &str, block: &str) -> String {
    let stripped = strip_managed_block(existing);
    if stripped.trim().is_empty() {
        block.to_string()
    } else {
        format!("{}\n{block}", stripped.trim_end())
    }
}

fn omp_writes(
    home: &Path,
    args: &ConnectArgs,
    v1: &str,
    key: &str,
) -> anyhow::Result<Vec<FileWrite>> {
    let dir = home.join(".omp/agent");
    let path = dir.join("models.yml");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing.contains("9router:") && !existing.contains(BEGIN) {
        anyhow::bail!(
            "{} already defines 9router; leaving it untouched",
            path.display()
        );
    }
    let auth = if key.is_empty() {
        "    auth: none\n".to_string()
    } else {
        "    apiKey: NINEROUTER_API_KEY\n".to_string()
    };
    let block = format!(
        "{BEGIN}\nproviders:\n  9router:\n    baseUrl: {v1}\n{auth}    api: openai-completions\n    authHeader: true\n    discovery:\n      type: openai-models-list\n{END}\n"
    );
    let mut writes = vec![FileWrite {
        path,
        contents: upsert_managed_block(&existing, &block),
    }];
    // Optional role pins in config.yml; unmanaged modelRoles backs off
    // (the user's own role map wins, discovery still connects).
    let roles: Vec<(&str, &Option<String>)> = vec![
        ("default", &args.default_model),
        ("smol", &args.smol_model),
        ("slow", &args.slow_model),
    ];
    if roles.iter().any(|(_, value)| value.is_some()) {
        let config_path = dir.join("config.yml");
        let config = std::fs::read_to_string(&config_path).unwrap_or_default();
        if config.contains("modelRoles:") && !config.contains(BEGIN) {
            crate::out_line(format_args!(
                "note: {} already defines modelRoles; role pins skipped",
                config_path.display()
            ))?;
        } else {
            let mut block = format!("{BEGIN}\nmodelRoles:\n");
            for (role, value) in roles {
                if let Some(model) = value {
                    use std::fmt::Write as _;
                    let _ = writeln!(block, "  {role}: {model}");
                }
            }
            block.push_str(END);
            block.push('\n');
            writes.push(FileWrite {
                path: config_path,
                contents: upsert_managed_block(&config, &block),
            });
        }
    }
    Ok(writes)
}

#[cfg(test)]
mod tests;
