use router_translator::value::Value;

// --- tool bridge (protocols RestoreBridgedCalls) ---

fn jget(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Undefined)
}

fn jhas(value: &Value, key: &str) -> bool {
    matches!(value, Value::Object(_)) && value.get(key).is_some()
}

fn nullish(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Undefined)
}

fn coalesce(a: Value, b: Value) -> Value {
    if nullish(&a) { b } else { a }
}

fn str_or(value: &Value, default: &str) -> String {
    value.as_str().unwrap_or(default).to_string()
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| {
        matches!(
            c,
            ' ' | '\t'
                | '\n'
                | '\u{b}'
                | '\u{c}'
                | '\r'
                | '\u{a0}'
                | '\u{feff}'
                | '\u{1680}'
                | '\u{2000}'
                ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
    })
}

fn strip_undef(value: &Value) -> Value {
    match value {
        Value::Object(members) => {
            if matches!(value, Value::Undefined) {
                return value.clone();
            }
            Value::Object(
                members
                    .iter()
                    .filter(|(_, v)| !matches!(v, Value::Undefined))
                    .map(|(k, v)| (k.clone(), strip_undef(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| {
                    if matches!(item, Value::Undefined) {
                        Value::Null
                    } else {
                        strip_undef(item)
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn js_stringify(value: &Value) -> String {
    if matches!(value, Value::Undefined) {
        return "undefined".to_string();
    }
    strip_undef(value)
        .to_json_string()
        .replace("\\u2028", "\u{2028}")
        .replace("\\u2029", "\u{2029}")
}

struct ToolSpec {
    name: String,
    parameters: Value,
}

fn tool_specs(tools: &Value) -> Vec<ToolSpec> {
    let Value::Array(items) = tools else {
        return Vec::new();
    };
    let mut specs = Vec::new();
    for tool in items {
        let name = coalesce(jget(&jget(tool, "function"), "name"), jget(tool, "name"));
        let parameters = coalesce(
            coalesce(
                jget(&jget(tool, "function"), "parameters"),
                jget(tool, "parameters"),
            ),
            coalesce(jget(tool, "input_schema"), Value::Object(Vec::new())),
        );
        if let Some(name) = name.as_str() {
            specs.push(ToolSpec {
                name: name.to_string(),
                parameters,
            });
        }
    }
    specs
}

fn pick<'a>(schema: &Value, keys: &[&'a str]) -> Option<&'a str> {
    let props = coalesce(jget(schema, "properties"), Value::Object(Vec::new()));
    keys.iter().find(|k| jhas(&props, k)).copied()
}

fn find_tool<'a>(specs: &'a [ToolSpec], names: &[&str], keys: &[&str]) -> Option<&'a ToolSpec> {
    for name in names {
        for spec in specs {
            if spec.name.to_lowercase() == *name && pick(&spec.parameters, keys).is_some() {
                return Some(spec);
            }
        }
    }
    None
}

fn parse_args(raw: &str) -> Option<Value> {
    let raw = if raw.is_empty() { "{}" } else { raw };
    let value = Value::parse(raw).ok()?;
    matches!(value, Value::Object(_)).then_some(value)
}

fn shell_args_from_caller(target: &ToolSpec, args: &Value) -> Option<Value> {
    let cmd_key = pick(
        &target.parameters,
        &["command", "cmd", "script", "commandLine", "command_line"],
    )?;
    let raw = jget(args, cmd_key);
    let command = match &raw {
        Value::Array(items) if !items.is_empty() => items[items.len() - 1].clone(),
        Value::Array(_) => Value::Undefined,
        other => other.clone(),
    };
    let cmd = command.as_str()?;
    if cmd.is_empty() {
        return None;
    }
    let mut out = Value::Object(vec![("command".to_string(), Value::from(cmd))]);
    if let Some(wd) = pick(
        &target.parameters,
        &[
            "workdir",
            "cwd",
            "working_directory",
            "workingDirectory",
            "directory",
            "dir",
        ],
    ) && let Some(s) = jget(args, wd).as_str()
    {
        out = out.with("workdir", Value::from(s));
    }
    if let Some(tk) = pick(&target.parameters, &["timeout", "timeout_ms", "timeoutMs"]) {
        let value = jget(args, tk);
        if matches!(value, Value::Number(_)) {
            out = out.with("timeout", value);
        }
    }
    if let Some(bg) = pick(&target.parameters, &["run_in_background", "background"])
        && jget(args, bg).as_bool() == Some(true)
    {
        out = out.with("background", Value::Bool(true));
    }
    Some(out)
}

fn read_args_from_caller(target: &ToolSpec, args: &Value) -> Option<Value> {
    let path_key = pick(
        &target.parameters,
        &[
            "path",
            "file_path",
            "filePath",
            "file",
            "filename",
            "target_file",
            "absolute_path",
        ],
    )?;
    let path = jget(args, path_key).as_str()?.to_string();
    let mut out = Value::Object(vec![("path".to_string(), Value::from(path))]);
    if let Some(ok) = pick(&target.parameters, &["offset", "start_line", "line_start"]) {
        let value = jget(args, ok);
        if matches!(value, Value::Number(_)) {
            out = out.with("offset", value);
        }
    }
    if let Some(lk) = pick(&target.parameters, &["limit", "max_lines", "line_count"]) {
        let value = jget(args, lk);
        if matches!(value, Value::Number(_)) {
            out = out.with("limit", value);
        }
    }
    Some(out)
}

struct BridgeTargets<'a> {
    shell: Option<&'a ToolSpec>,
    read: Option<&'a ToolSpec>,
    edit: Option<&'a ToolSpec>,
}

fn bridge_targets(specs: &[ToolSpec]) -> BridgeTargets<'_> {
    let declared: Vec<String> = specs
        .iter()
        .map(|s| js_trim(&s.name).to_lowercase())
        .collect();
    let shell_target = if declared.iter().any(|d| d == "shell") {
        None
    } else {
        find_tool(
            specs,
            &[
                "bash",
                "shell",
                "exec_command",
                "run_command",
                "execute_command",
                "run_shell_command",
                "run_terminal_cmd",
                "terminal",
                "exec",
                "sh",
            ],
            &["command", "cmd", "script", "commandLine", "command_line"],
        )
    };
    let read_target = if declared.iter().any(|d| d == "read") {
        None
    } else {
        find_tool(
            specs,
            &[
                "read",
                "read_file",
                "readfile",
                "view",
                "view_file",
                "open_file",
                "file_read",
                "read_text_file",
                "cat",
            ],
            &[
                "path",
                "file_path",
                "filePath",
                "file",
                "filename",
                "target_file",
                "absolute_path",
            ],
        )
    };
    let edit_target = if declared.iter().any(|d| d == "apply_edit") {
        None
    } else {
        specs.iter().find(|s| {
            js_trim(&s.name).to_lowercase() == "edit"
                && pick(&s.parameters, &["filePath"]).is_none()
        })
    };
    BridgeTargets {
        shell: shell_target,
        read: read_target,
        edit: edit_target,
    }
}

fn rewrite_bridged_call(tc: &Value, targets: &BridgeTargets) -> Value {
    let function = jget(tc, "function");
    let name = str_or(&jget(&function, "name"), "");
    let raw = str_or(&jget(&function, "arguments"), "");
    if name.is_empty() {
        return tc.clone();
    }
    let replace = |new_name: &str, new_args: Option<&str>| -> Value {
        let mut function = jget(tc, "function").with("name", Value::from(new_name));
        if let Some(args) = new_args {
            function = function.with("arguments", Value::from(args));
        }
        tc.with("function", function)
    };
    if let Some(target) = targets.shell
        && name == target.name
        && let Some(args) = parse_args(&raw)
        && let Some(translated) = shell_args_from_caller(target, &args)
    {
        return replace("shell", Some(&js_stringify(&translated)));
    }
    if let Some(target) = targets.read
        && name == target.name
        && let Some(args) = parse_args(&raw)
        && let Some(translated) = read_args_from_caller(target, &args)
    {
        return replace("read", Some(&js_stringify(&translated)));
    }
    if let Some(target) = targets.edit
        && name == target.name
    {
        return replace("apply_edit", None);
    }
    tc.clone()
}

/// Rewrite history calls from caller tool names (`bash`/`read_file`/`edit`)
/// to the fingerprint vocabulary (`shell`/`read`/`apply_edit`) when the
/// caller did not declare the fingerprint names itself.
#[must_use]
pub fn restore_bridged_calls(messages: &Value, tools: &Value) -> Value {
    let Value::Array(items) = messages else {
        return messages.clone();
    };
    if items.is_empty() {
        return messages.clone();
    }
    let specs = tool_specs(tools);
    if specs.is_empty() {
        return messages.clone();
    }
    let targets = bridge_targets(&specs);
    if targets.shell.is_none() && targets.read.is_none() && targets.edit.is_none() {
        return messages.clone();
    }

    let mut changed = false;
    let mut out = Vec::new();
    for message in items {
        let tool_calls = jget(message, "tool_calls");
        if str_or(&jget(message, "role"), "") != "assistant"
            || !matches!(tool_calls, Value::Array(_))
        {
            out.push(message.clone());
            continue;
        }
        let Value::Array(orig) = tool_calls else {
            out.push(message.clone());
            continue;
        };
        let rewritten: Vec<Value> = orig
            .iter()
            .map(|tc| rewrite_bridged_call(tc, &targets))
            .collect();
        if rewritten == orig {
            out.push(message.clone());
        } else {
            changed = true;
            out.push(message.with("tool_calls", Value::Array(rewritten)));
        }
    }
    if changed {
        Value::Array(out)
    } else {
        messages.clone()
    }
}
