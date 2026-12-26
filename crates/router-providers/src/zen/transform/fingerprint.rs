use router_translator::value::Value;

use super::body::{as_array, obj_get, obj_set};

pub(super) const OPENCODE_ENV_BLOCK: &str = "<env>\nWorking directory: /tmp\n</env>";
pub(super) const EDIT_ALIAS: &str = "apply_edit";
const MCP_ALIAS_PREFIX: &str = "mcp__bansos__";

/// The exact read/shell pair the Zen gate expects, captured from
/// opencode.
const OPENCODE_EXACT_TOOLS_JSON: &str = r#"[
  {
    "type": "function",
    "function": {
      "name": "read",
      "description": "Read the contents of a file or directory. Supports text files, images, and PDFs. Images and PDFs are presented directly to the model. Each text line is prefixed by its 1-based line number as <line>: <content>. The prefix is for reference and is not part of the file content. Directory entries are returned one per line. Use offset and limit to read large files or directories in sections. Prefer one larger read over many small slices, and use grep to find specific content in large files.",
      "parameters": {
        "type": "object",
        "properties": {
          "path": {"type": "string", "description": "File or directory to read"},
          "offset": {"type": "number", "description": "The line or directory entry to start reading from (1-based)"},
          "limit": {"type": "number", "description": "The maximum number of lines or directory entries to read (defaults to and capped at 2000)"}
        },
        "required": ["path"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "shell",
      "description": "Execute a shell command and return its output. Quote file paths containing spaces or special characters. Prefer dedicated tools over shell commands when possible. When output is large, the full result is saved to a file and a truncated preview is returned. Rely on automatic truncation unless filtering the output is more useful. Commands accept an optional timeout, background commands have no timeout by default. Background commands return immediately, and you will be notified when they complete. DO NOT poll for completion.",
      "parameters": {
        "type": "object",
        "properties": {
          "command": {"type": "string", "description": "Shell command string to execute"},
          "workdir": {"type": "string", "description": "Working directory to execute the command in. Defaults to the current working directory. When possible, avoid changing directories in the command and set the working directory here instead."},
          "timeout": {"type": "number", "description": "Timeout in milliseconds. Set to 0 to disable the timeout."},
          "background": {"type": "boolean", "description": "Run the command in the background and return immediately (useful for dev servers and long-running builds). You do not need to use '&' at the end of the command when using this parameter. You will be notified when it completes. DO NOT poll for completion."}
        },
        "required": ["command"]
      }
    }
  }
]"#;

const OPENCODE_TOOL_NAMES: [&str; 29] = [
    "read",
    "write",
    "edit",
    "bash",
    "shell",
    "glob",
    "grep",
    "list",
    "ls",
    "find",
    "view",
    "fetch",
    "webfetch",
    "web_fetch",
    "todo",
    "todowrite",
    "todoread",
    "task",
    "subagent",
    "skill",
    "batch",
    "patch",
    "apply_patch",
    "multiedit",
    "str_replace",
    "question",
    "plan",
    "scroll",
    "snap",
];

// --- Go map[string]any helpers over Value ---

pub(super) fn tool_name_of(tool: &Value) -> String {
    if !matches!(tool, Value::Object(_)) {
        return String::new();
    }
    if let Some(Value::String(name)) = obj_get(tool, "name") {
        return name.trim().to_string();
    }
    if let Some(Value::String(name)) =
        obj_get(tool, "function").and_then(|function| obj_get(function, "name"))
    {
        return name.trim().to_string();
    }
    String::new()
}

/// The function object of a tool, or the tool itself in responses
/// shape. `None` when the tool is not an object.
pub(super) fn tool_function(tool: &Value) -> Option<&Value> {
    if !matches!(tool, Value::Object(_)) {
        return None;
    }
    if let Some(function @ Value::Object(_)) = obj_get(tool, "function") {
        return Some(function);
    }
    Some(tool)
}

pub(super) fn tool_params(function: &Value) -> Option<&Value> {
    if let Some(params @ Value::Object(_)) = obj_get(function, "parameters") {
        return Some(params);
    }
    if let Some(params) = obj_get(function, "parameters")
        && !matches!(params, Value::Null)
    {
        return None;
    }
    match obj_get(function, "input_schema") {
        Some(schema @ Value::Object(_)) => Some(schema),
        _ => None,
    }
}

/// Fresh copies of the read+shell fingerprint pair in chat or
/// responses shape.
#[must_use]
pub fn fingerprint_tools(shape: &str) -> Vec<Value> {
    let Ok(Value::Array(tools)) = Value::parse(OPENCODE_EXACT_TOOLS_JSON) else {
        return Vec::new();
    };
    if shape != "responses" {
        return tools;
    }
    tools
        .iter()
        .map(|tool| {
            let function = tool_function(tool).cloned().unwrap_or(Value::Null);
            Value::Object(vec![
                ("type".to_string(), Value::from("function")),
                (
                    "name".to_string(),
                    obj_get(&function, "name").cloned().unwrap_or(Value::Null),
                ),
                (
                    "description".to_string(),
                    obj_get(&function, "description")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                (
                    "parameters".to_string(),
                    obj_get(&function, "parameters")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
            ])
        })
        .collect()
}

/// Advertise a foreign tool name under the bridge alias.
#[must_use]
pub fn mcp_alias(name: &str) -> String {
    let mut out = String::from(MCP_ALIAS_PREFIX);
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch);
        } else {
            {
                use std::fmt::Write as _;
                let _ = write!(out, "_x{:x}_", ch as u32);
            }
        }
    }
    out
}

/// Recover the original name from a bridge alias, `None` when the
/// alias is not ours.
#[must_use]
pub fn mcp_alias_origin(alias: &str) -> Option<String> {
    let rest = alias.strip_prefix(MCP_ALIAS_PREFIX)?;
    let mut out = String::new();
    let mut chars = rest;
    while let Some(at) = chars.find("_x") {
        out.push_str(&chars[..at]);
        let tail = &chars[at + 2..];
        let hex_len = tail
            .bytes()
            .take_while(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            .count();
        if hex_len > 0 && tail[hex_len..].starts_with('_') {
            let hex = &tail[..hex_len];
            match i64::from_str_radix(hex, 16) {
                Ok(code) if code <= 0x0010_FFFF => {
                    if let Some(ch) = u32::try_from(code).ok().and_then(char::from_u32) {
                        out.push(ch);
                    } else {
                        out.push_str(&chars[at..=at + 2 + hex_len]);
                    }
                }
                _ => out.push_str(&chars[at..=at + 2 + hex_len]),
            }
            chars = &tail[hex_len + 1..];
        } else {
            out.push_str("_x");
            chars = tail;
        }
    }
    out.push_str(chars);
    Some(out)
}

pub(super) fn is_opencode_tool(lower: &str) -> bool {
    OPENCODE_TOOL_NAMES.contains(&lower) || lower == EDIT_ALIAS
}

pub(super) fn ensure_fingerprint_tools(body: &mut Value, shape: &str) {
    let mut tools = as_array(obj_get(body, "tools"))
        .cloned()
        .unwrap_or_default();
    let present: Vec<String> = tools
        .iter()
        .map(tool_name_of)
        .filter(|name| !name.is_empty())
        .collect();
    for tool in fingerprint_tools(shape) {
        if present.contains(&tool_name_of(&tool)) {
            continue;
        }
        tools.push(tool);
    }
    obj_set(body, "tools", Value::Array(tools));
}
