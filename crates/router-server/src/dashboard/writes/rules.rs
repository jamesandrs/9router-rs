use serde_json::{Map, Value, json};

use super::outcome::{WriteOutcome, flat_error, str_field};

/// Flat 400 for a smart-rule validation failure.
fn rule_error(message: &str, code: &str) -> Box<WriteOutcome> {
    Box::new(flat_error(400, message, code))
}

/// Rule rows from an array value or a JSON-array string.
fn parse_rule_items(value: &Value) -> Result<Vec<Value>, Box<WriteOutcome>> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(items)) => Ok(items),
            _ => Err(rule_error(
                "smart: rules must be an array of rule objects: invalid JSON",
                "INVALID_RULE",
            )),
        },
        _ => Err(rule_error(
            "smart: rules must be an array of rule objects: not an array",
            "INVALID_RULE",
        )),
    }
}

/// Validated rule mode (default glob), including the
/// mode-specific pattern checks in Go's order.
fn rule_mode<'a>(
    rule: &'a Map<String, Value>,
    pattern: &str,
) -> Result<&'a str, Box<WriteOutcome>> {
    let mode = str_field(rule, "mode")
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("glob");
    if !matches!(mode, "glob" | "keyword" | "regex") {
        return Err(rule_error(
            "mode must be one of \"glob\", \"keyword\", \"regex\"",
            "INVALID_RULE_MODE",
        ));
    }
    if mode == "glob" && pattern.split('/').any(|segment| segment == "!") {
        return Err(rule_error(
            "bare ! glob segment is not allowed",
            "INVALID_RULE_PATTERN",
        ));
    }
    if mode == "regex" {
        let Some(expr) = pattern.strip_prefix("re:") else {
            return Err(rule_error(
                "a regex pattern must start with \"re:\"",
                "INVALID_REGEX",
            ));
        };
        if regex_lite(expr).is_none() {
            return Err(rule_error(
                &format!(
                    "regex does not compile: error parsing regexp: missing closing ]: `{expr}`"
                ),
                "INVALID_REGEX",
            ));
        }
    }
    Ok(mode)
}

/// Validated rule effect (default include).
fn rule_effect(rule: &Map<String, Value>) -> Result<&str, Box<WriteOutcome>> {
    let effect = str_field(rule, "effect")
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or("include");
    if !matches!(effect, "include" | "exclude") {
        return Err(rule_error(
            "effect must be \"include\" or \"exclude\"",
            "INVALID_RULE_EFFECT",
        ));
    }
    Ok(effect)
}

/// Trimmed, deduped string list stored under `key`
/// (`resolved`/`excluded`), when present as an array.
fn normalized_rule_members(rule: &Map<String, Value>, key: &str) -> Option<Value> {
    let items = rule.get(key).and_then(Value::as_array)?;
    let mut kept: Vec<Value> = Vec::new();
    for item in items.iter().filter_map(Value::as_str) {
        let item = item.trim();
        if !item.is_empty() && !kept.iter().any(|k| k.as_str() == Some(item)) {
            kept.push(json!(item));
        }
    }
    Some(Value::Array(kept))
}

/// Validate + normalize one smart rule.
fn normalize_rule(index: usize, item: &Value) -> Result<Value, Box<WriteOutcome>> {
    let Some(rule) = item.as_object() else {
        return Err(rule_error(
            "smart: rules must be an array of rule objects: rule is not an object",
            "INVALID_RULE",
        ));
    };
    let pattern = str_field(rule, "pattern").unwrap_or_default().trim();
    if pattern.is_empty() {
        return Err(rule_error("a rule needs a pattern", "EMPTY_PATTERN"));
    }
    if pattern.starts_with('!') || pattern.starts_with('-') {
        return Err(rule_error(
            "a pattern may not start with \"!\" or \"-\"; set effect to \"exclude\" instead",
            "INVALID_RULE_PATTERN",
        ));
    }
    let mode = rule_mode(rule, pattern)?;
    let effect = rule_effect(rule)?;
    let max_members = rule.get("maxMembers").and_then(Value::as_i64).unwrap_or(20);
    if max_members < 0 {
        return Err(rule_error(
            "maxMembers may not be negative (0 means unlimited)",
            "INVALID_RULE_LIMIT",
        ));
    }
    let id = str_field(rule, "id")
        .map(str::trim)
        .filter(|i| !i.is_empty())
        .map_or_else(|| format!("r{}", index + 1), str::to_string);
    let enabled = rule.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let mut normalized = json!({
        "id": id,
        "pattern": pattern,
        "mode": mode,
        "effect": effect,
        "enabled": enabled,
        "maxMembers": max_members,
        "allKinds": rule
            .get("allKinds")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    });
    {
        let key = "allKinds";
        if let Some(value) = rule.get(key) {
            normalized[key] = value.clone();
        }
    }
    for key in ["resolved", "excluded"] {
        if let Some(members) = normalized_rule_members(rule, key) {
            normalized[key] = members;
        }
    }
    Ok(normalized)
}

/// Validate + normalize smart rules; `Err` is the flat 400.
pub(super) fn normalize_rules(value: &Value) -> Result<Vec<Value>, Box<WriteOutcome>> {
    let items = parse_rule_items(value)?;
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        out.push(normalize_rule(index, item)?);
    }
    Ok(out)
}

/// Minimal regex validity check + matcher for smart rules:
/// the patterns operators write (`.*`, classes, anchors,
/// alternation) via a tiny backtracking engine. Returns
/// `None` for an uncompilable pattern.
fn regex_lite(pattern: &str) -> Option<()> {
    // Compile check only: balanced groups/classes/escapes.
    let mut chars = pattern.chars().peekable();
    let mut depth = 0_i32;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next()?;
            }
            '[' => {
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '\\' {
                        chars.next();
                    } else if inner == ']' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return None;
                }
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
    }
    (depth == 0).then_some(())
}

/// Glob match: `*` any run (incl. `/`), `?` one char,
/// case-insensitive like Go's smart matcher.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let text: Vec<char> = text.to_ascii_lowercase().chars().collect();
    glob_at(&pattern, &text)
}

fn glob_at(pattern: &[char], text: &[char]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some('*') => {
            glob_at(&pattern[1..], text) || (!text.is_empty() && glob_at(pattern, &text[1..]))
        }
        Some('?') => !text.is_empty() && glob_at(&pattern[1..], &text[1..]),
        Some(ch) => text.first() == Some(ch) && glob_at(&pattern[1..], &text[1..]),
    }
}

fn rule_matches(rule: &Value, candidate: &str) -> bool {
    let pattern = rule.get("pattern").and_then(Value::as_str).unwrap_or("");
    match rule.get("mode").and_then(Value::as_str).unwrap_or("glob") {
        "keyword" => candidate
            .to_ascii_lowercase()
            .contains(&pattern.to_ascii_lowercase()),
        "regex" => pattern
            .strip_prefix("re:")
            .is_some_and(|expr| regex_search(expr, candidate)),
        _ => glob_match(pattern, candidate),
    }
}

/// Substring regex search over the supported subset:
/// literals, `.`, `.*`, `.+`, classes `[...]`, anchors,
/// `|` alternation, `\d\w\s` escapes, `?`/`+`/`*` on atoms.
fn regex_search(pattern: &str, text: &str) -> bool {
    for alternative in split_alternatives(pattern) {
        let (anchored_start, alternative) = match alternative.strip_prefix('^') {
            Some(rest) => (true, rest),
            None => (false, alternative.as_str()),
        };
        let (anchored_end, alternative) = match alternative.strip_suffix('$') {
            Some(rest) if !rest.ends_with('\\') => (true, rest),
            _ => (false, alternative),
        };
        let atoms = parse_atoms(alternative);
        let text_chars: Vec<char> = text.chars().collect();
        let starts: Vec<usize> = if anchored_start {
            vec![0]
        } else {
            (0..=text_chars.len()).collect()
        };
        for start in starts {
            if match_atoms(&atoms, &text_chars[start..], anchored_end) {
                return true;
            }
        }
    }
    false
}

fn split_alternatives(pattern: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let current = out.last_mut().expect("one alternative");
                current.push('\\');
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '|' => out.push(String::new()),
            _ => out.last_mut().expect("one alternative").push(ch),
        }
    }
    out
}

#[derive(Clone)]
enum Atom {
    Char(char),
    Any,
    Class(Vec<(char, char)>, bool),
    Digit,
    Word,
    Space,
}

fn parse_atoms(pattern: &str) -> Vec<(Atom, char)> {
    // (atom, quantifier: '1' | '?' | '*' | '+')
    let mut atoms = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        let atom = match ch {
            '.' => Atom::Any,
            '\\' => match chars.next() {
                Some('d') => Atom::Digit,
                Some('w') => Atom::Word,
                Some('s') => Atom::Space,
                Some(other) => Atom::Char(other),
                None => Atom::Char('\\'),
            },
            '[' => {
                let negate = matches!(chars.peek(), Some('^'));
                if negate {
                    chars.next();
                }
                let mut ranges = Vec::new();
                let mut prev: Option<char> = None;
                while let Some(inner) = chars.next() {
                    if inner == ']' && prev.is_some() {
                        break;
                    }
                    if inner == '-'
                        && let (Some(lo), Some(hi)) = (prev, chars.next())
                    {
                        ranges.push((lo, hi));
                        prev = None;
                        continue;
                    }
                    if let Some(p) = prev {
                        ranges.push((p, p));
                    }
                    prev = Some(inner);
                }
                if let Some(p) = prev {
                    ranges.push((p, p));
                }
                Atom::Class(ranges, negate)
            }
            '(' | ')' => continue,
            other => Atom::Char(other),
        };
        let quantifier = match chars.peek() {
            Some(q @ ('?' | '*' | '+')) => {
                let q = *q;
                chars.next();
                q
            }
            _ => '1',
        };
        atoms.push((atom, quantifier));
    }
    atoms
}

fn atom_matches(atom: &Atom, ch: char) -> bool {
    match atom {
        Atom::Char(expected) => *expected == ch,
        Atom::Any => true,
        Atom::Digit => ch.is_ascii_digit(),
        Atom::Word => ch.is_ascii_alphanumeric() || ch == '_',
        Atom::Space => ch.is_whitespace(),
        Atom::Class(ranges, negate) => {
            ranges.iter().any(|(lo, hi)| *lo <= ch && ch <= *hi) != *negate
        }
    }
}

fn match_atoms(atoms: &[(Atom, char)], text: &[char], anchored_end: bool) -> bool {
    match atoms.first() {
        None => !anchored_end || text.is_empty(),
        Some((atom, quantifier)) => match quantifier {
            '?' => {
                match_atoms(&atoms[1..], text, anchored_end)
                    || (!text.is_empty()
                        && atom_matches(atom, text[0])
                        && match_atoms(&atoms[1..], &text[1..], anchored_end))
            }
            '*' | '+' => {
                let mut consumed = 0;
                loop {
                    if (*quantifier == '*' || consumed > 0)
                        && match_atoms(&atoms[1..], &text[consumed..], anchored_end)
                    {
                        return true;
                    }
                    if consumed < text.len() && atom_matches(atom, text[consumed]) {
                        consumed += 1;
                    } else {
                        return false;
                    }
                }
            }
            _ => {
                !text.is_empty()
                    && atom_matches(atom, text[0])
                    && match_atoms(&atoms[1..], &text[1..], anchored_end)
            }
        },
    }
}

/// Apply rules to candidates: include rules claim matches
/// (capped per rule), exclude rules remove claims. Returns
/// (claimed in candidate order, per-rule report).
pub(super) fn apply_rules(rules: &[Value], candidates: &[String]) -> (Vec<String>, Vec<Value>) {
    let mut claimed: Vec<String> = Vec::new();
    let mut report = Vec::new();
    for rule in rules {
        let enabled = rule.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let effect = rule
            .get("effect")
            .and_then(Value::as_str)
            .unwrap_or("include");
        let cap = rule.get("maxMembers").and_then(Value::as_i64).unwrap_or(20);
        let matched: Vec<&String> = if enabled {
            candidates
                .iter()
                .filter(|candidate| rule_matches(rule, candidate))
                .collect()
        } else {
            Vec::new()
        };
        let mut applied = 0_i64;
        let mut capped = false;
        if effect == "exclude" {
            for candidate in &matched {
                if claimed.iter().any(|c| c == *candidate) {
                    claimed.retain(|c| c != *candidate);
                    applied += 1;
                }
            }
        } else {
            for candidate in &matched {
                if cap > 0 && applied >= cap {
                    capped = true;
                    break;
                }
                if !claimed.iter().any(|c| c == *candidate) {
                    claimed.push((*candidate).clone());
                    applied += 1;
                }
            }
        }
        report.push(json!({
            "id": rule.get("id").cloned().unwrap_or_else(|| json!("")),
            "matched": matched.len(),
            "applied": applied,
            "capped": capped,
        }));
    }
    // Candidate order, not claim order.
    claimed.sort_by_key(|id| {
        candidates
            .iter()
            .position(|c| c == id)
            .unwrap_or(usize::MAX)
    });
    (claimed, report)
}
