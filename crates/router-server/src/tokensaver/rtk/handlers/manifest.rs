//! env/deps families, adapted from rtk-ai/rtk v1.4.0
//! `src/cmds/system/{env_cmd,deps}.rs` (Apache-2.0).
//! Secret-named env values are redacted (divergence).

use super::{CAP_LIST, CAP_WARNINGS, Verdict};
use serde_json::Value;
use std::fmt::Write as _;

// --- env --------------------------------------------------------------

pub(super) fn env(args: &[String], out: &str) -> String {
    let filter = args.iter().find(|a| !a.starts_with('-'));
    let mut vars: Vec<(String, String)> = out
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.to_string()))
        .filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .collect();
    if vars.is_empty() {
        return out.to_string();
    }
    vars.sort();
    let total = vars.len();
    let (mut path_v, mut lang_v, mut cloud_v, mut tool_v, mut other_v) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (key, value) in &vars {
        if let Some(f) = filter
            && !key.to_lowercase().contains(&f.to_lowercase())
        {
            continue;
        }
        let display = if is_secret_name(key) {
            "[redacted]".to_string()
        } else if value.len() > 100 {
            format!(
                "{}... ({} chars)",
                value.chars().take(50).collect::<String>(),
                value.chars().count()
            )
        } else {
            value.clone()
        };
        let entry = (key.clone(), display);
        if key.contains("PATH") {
            path_v.push(entry);
        } else if is_lang_var(key) {
            lang_v.push(entry);
        } else if is_cloud_var(key) {
            cloud_v.push(entry);
        } else if is_tool_var(key) {
            tool_v.push(entry);
        } else if filter.is_some() || is_interesting_var(key) {
            other_v.push(entry);
        }
    }
    let mut body = String::new();
    if !path_v.is_empty() {
        let _ = writeln!(body, "PATH Variables:");
        for (k, v) in &path_v {
            if k == "PATH" && v != "[redacted]" {
                let paths: Vec<&str> = v.split(':').collect();
                let _ = writeln!(body, "  PATH ({} entries):", paths.len());
                for p in paths.iter().take(CAP_WARNINGS) {
                    let _ = writeln!(body, "    {p}");
                }
                if paths.len() > CAP_WARNINGS {
                    let _ = writeln!(body, "    ... +{} more", paths.len() - CAP_WARNINGS);
                }
            } else {
                let _ = writeln!(body, "  {k}={v}");
            }
        }
    }
    for (title, group) in [
        ("Language/Runtime", &lang_v),
        ("Cloud/Services", &cloud_v),
        ("Tools", &tool_v),
    ] {
        if !group.is_empty() {
            let _ = writeln!(body, "\n{title}:");
            for (k, v) in group {
                let _ = writeln!(body, "  {k}={v}");
            }
        }
    }
    if !other_v.is_empty() {
        let _ = writeln!(body, "\nOther:");
        for (k, v) in other_v.iter().take(CAP_LIST) {
            let _ = writeln!(body, "  {k}={v}");
        }
        if other_v.len() > CAP_LIST {
            let _ = writeln!(body, "  ... +{} more", other_v.len() - CAP_LIST);
        }
    }
    if filter.is_none() {
        let shown = path_v.len()
            + lang_v.len()
            + cloud_v.len()
            + tool_v.len()
            + other_v.len().min(CAP_LIST);
        let _ = writeln!(body, "\nTotal: {total} vars (showing {shown} relevant)");
    }
    body
}

fn is_secret_name(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
    ]
    .iter()
    .any(|p| upper.contains(p))
}

fn is_lang_var(key: &str) -> bool {
    [
        "RUST", "CARGO", "PYTHON", "PIP", "NODE", "NPM", "YARN", "DENO", "BUN", "JAVA", "MAVEN",
        "GRADLE", "GO", "GOPATH", "GOROOT", "RUBY", "GEM", "PERL", "PHP", "DOTNET", "NUGET",
    ]
    .iter()
    .any(|p| key.to_uppercase().contains(p))
}

fn is_cloud_var(key: &str) -> bool {
    [
        "AWS",
        "AZURE",
        "GCP",
        "GOOGLE_CLOUD",
        "DOCKER",
        "KUBERNETES",
        "K8S",
        "HELM",
        "TERRAFORM",
        "VAULT",
        "CONSUL",
        "NOMAD",
    ]
    .iter()
    .any(|p| key.to_uppercase().contains(p))
}

fn is_tool_var(key: &str) -> bool {
    [
        "EDITOR",
        "VISUAL",
        "SHELL",
        "TERM",
        "GIT",
        "SSH",
        "GPG",
        "BREW",
        "HOMEBREW",
        "XDG",
        "CLAUDE",
        "ANTHROPIC",
    ]
    .iter()
    .any(|p| key.to_uppercase().contains(p))
}

fn is_interesting_var(key: &str) -> bool {
    ["HOME", "USER", "LANG", "LC_", "TZ", "PWD", "OLDPWD"]
        .iter()
        .any(|p| key.to_uppercase().starts_with(p))
}

// --- deps -------------------------------------------------------------

const MAX_DEPS: usize = CAP_WARNINGS;
const MAX_DEV_DEPS: usize = 5;

pub(super) fn deps(args: &[String], out: &str) -> Verdict {
    let hint = args.first().map_or("", String::as_str);
    let kind = if hint.ends_with("Cargo.toml") || out.contains("[dependencies]") {
        "cargo"
    } else if hint.ends_with("package.json")
        || (out.trim_start().starts_with('{') && out.contains("\"dependencies\""))
    {
        "package"
    } else if hint.ends_with("requirements.txt") {
        "requirements"
    } else if hint.ends_with("pyproject.toml") || out.contains("[project]") {
        "pyproject"
    } else if hint.ends_with("go.mod") || out.starts_with("module ") {
        "gomod"
    } else {
        return Verdict::Passthrough;
    };
    let (title, body) = match kind {
        "cargo" => ("Rust (Cargo.toml):\n", summarize_cargo(out)),
        "package" => ("Node.js (package.json):\n", summarize_package(out)),
        "requirements" => ("Python (requirements.txt):\n", summarize_requirements(out)),
        "pyproject" => ("Python (pyproject.toml):\n", summarize_pyproject(out)),
        _ => ("Go (go.mod):\n", summarize_gomod(out)),
    };
    if body.is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(format!("{title}{body}"))
    }
}

fn dep_list(out: &mut String, title: &str, deps: &[String], cap: usize) {
    if deps.is_empty() {
        return;
    }
    let _ = writeln!(out, "  {title} ({}):", deps.len());
    for dep in deps.iter().take(cap) {
        let _ = writeln!(out, "    {dep}");
    }
    if deps.len() > cap {
        let _ = writeln!(out, "    ... +{} more", deps.len() - cap);
    }
}

fn summarize_cargo(content: &str) -> String {
    use std::sync::LazyLock;
    static DEP: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"^([a-zA-Z0-9_-]+)\s*=\s*(?:"([^"]+)"|.*version\s*=\s*"([^"]+)")"#)
            .expect("valid regex")
    });
    static SECTION: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^\[([^\]]+)\]").expect("valid regex"));
    let (mut section, mut deps, mut dev) = (String::new(), Vec::new(), Vec::new());
    for line in content.lines() {
        if let Some(caps) = SECTION.captures(line) {
            section = caps[1].to_string();
        } else if let Some(caps) = DEP.captures(line) {
            let version = caps
                .get(2)
                .or_else(|| caps.get(3))
                .map_or("*", |m| m.as_str());
            let dep = format!("{} ({version})", &caps[1]);
            match section.as_str() {
                "dependencies" => deps.push(dep),
                "dev-dependencies" => dev.push(dep),
                _ => {}
            }
        }
    }
    let mut out = String::new();
    dep_list(&mut out, "Dependencies", &deps, MAX_DEPS);
    dep_list(&mut out, "Dev", &dev, MAX_DEV_DEPS);
    out
}

fn summarize_package(content: &str) -> String {
    let Ok(json) = serde_json::from_str::<Value>(content.trim_start_matches('\u{feff}')) else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(name) = json["name"].as_str() {
        let _ = writeln!(
            out,
            "  {name} @ {}",
            json["version"].as_str().unwrap_or("?")
        );
    }
    if let Some(deps) = json["dependencies"].as_object() {
        let list: Vec<String> = deps
            .iter()
            .map(|(n, v)| format!("{n} ({})", v.as_str().unwrap_or("*")))
            .collect();
        dep_list(&mut out, "Dependencies", &list, MAX_DEPS);
    }
    if let Some(dev) = json["devDependencies"].as_object() {
        let list: Vec<String> = dev.keys().cloned().collect();
        dep_list(&mut out, "Dev Dependencies", &list, MAX_DEV_DEPS);
    }
    out
}

fn summarize_requirements(content: &str) -> String {
    let deps: Vec<String> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| {
            l.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .map(str::to_string)
        .collect();
    let mut out = String::new();
    dep_list(&mut out, "Packages", &deps, MAX_DEPS);
    out
}

fn summarize_pyproject(content: &str) -> String {
    let mut in_deps = false;
    let mut deps = Vec::new();
    for line in content.lines() {
        if line.contains("dependencies") && line.contains('[') {
            in_deps = true;
            continue;
        }
        if in_deps {
            if line.trim() == "]" {
                break;
            }
            let cleaned = line
                .trim()
                .trim_matches(|c| c == '"' || c == '\'' || c == ',');
            if !cleaned.is_empty() {
                deps.push(cleaned.to_string());
            }
        }
    }
    let mut out = String::new();
    dep_list(&mut out, "Dependencies", &deps, MAX_DEPS);
    out
}

fn summarize_gomod(content: &str) -> String {
    let (mut module, mut go_version, mut deps, mut in_require) =
        (String::new(), String::new(), Vec::new(), false);
    for raw in content.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("module ") {
            module = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("go ") {
            go_version = rest.to_string();
        } else if line == "require (" {
            in_require = true;
        } else if line == ")" {
            in_require = false;
        } else if in_require && !line.starts_with("//") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                deps.push(format!("{} {}", parts[0], parts[1]));
            }
        } else if let Some(rest) = line.strip_prefix("require ")
            && !line.contains('(')
        {
            deps.push(rest.to_string());
        }
    }
    let mut out = String::new();
    if !module.is_empty() {
        let _ = writeln!(out, "  {module} (go {go_version})");
    }
    dep_list(&mut out, "Dependencies", &deps, MAX_DEPS);
    out
}
