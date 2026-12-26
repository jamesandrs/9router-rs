use std::collections::BTreeMap;

use super::model::Identity;

/// One SQLite cell for identity row selection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SqliteCell {
    /// `"null"` | `"int"` | `"float"` | `"text"` | `"blob"`.
    pub kind: String,
    pub int: i64,
    pub float: f64,
    pub text: String,
}

/// Rank a `time_updated`/`time_created` cell: numeric by value, text
/// (ISO timestamps) lexicographically after numeric zeroes.
#[must_use]
#[allow(clippy::cast_precision_loss)] // Go float64(cell.Int), exact semantics
pub fn sqlite_order_key(cell: &SqliteCell) -> (f64, String) {
    match cell.kind.as_str() {
        "int" => (cell.int as f64, String::new()),
        "float" => (cell.float, String::new()),
        "text" => match cell.text.parse::<f64>() {
            Ok(n) => (n, String::new()),
            Err(_) => (0.0, cell.text.clone()),
        },
        _ => (0.0, String::new()),
    }
}

/// Pick the newest identity from `session_v2` rows, falling back to
/// legacy `session` rows.
#[must_use]
pub fn pick_local(
    session_v2: &[BTreeMap<String, SqliteCell>],
    session: &[BTreeMap<String, SqliteCell>],
) -> Option<Identity> {
    for (rows, order_by) in [(session_v2, "time_updated"), (session, "time_created")] {
        let mut best: Option<Identity> = None;
        let mut best_key = 0.0f64;
        let mut best_text = String::new();
        for row in rows {
            let (Some(id), Some(project)) = (row.get("id"), row.get("project_id")) else {
                continue;
            };
            if id.kind != "text"
                || project.kind != "text"
                || id.text.is_empty()
                || project.text.is_empty()
            {
                continue;
            }
            let (key, text) = row
                .get(order_by)
                .map_or((0.0, String::new()), sqlite_order_key);
            if best.is_none()
                || key > best_key
                || (key.total_cmp(&best_key).is_eq() && text > best_text)
            {
                best = Some(Identity {
                    session: id.text.clone(),
                    project: project.text.clone(),
                    ..Identity::default()
                });
                best_key = key;
                best_text = text;
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

fn go_filepath_join(parts: &[&str]) -> String {
    // filepath.Join on unix: join with /, then Clean.
    let joined = parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        return ".".to_string();
    }
    let absolute = joined.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if stack.last().is_some_and(|last| *last != "..") {
                    stack.pop();
                } else if !absolute {
                    stack.push("..");
                }
            }
            _ => stack.push(part),
        }
    }
    let cleaned = stack.join("/");
    if absolute {
        format!("/{cleaned}")
    } else if cleaned.is_empty() {
        ".".to_string()
    } else {
        cleaned
    }
}

/// Local OpenCode DB candidate paths, in probe order.
#[must_use]
pub fn candidates(home: &str, local_app_data: &str) -> Vec<String> {
    let mut candidates = vec![
        go_filepath_join(&[home, ".local", "share", "opencode", "opencode.db"]),
        go_filepath_join(&[
            home,
            "Library",
            "Application Support",
            "opencode",
            "opencode.db",
        ]),
    ];
    if !local_app_data.is_empty() {
        candidates.push(go_filepath_join(&[
            local_app_data,
            "opencode",
            "opencode.db",
        ]));
    }
    candidates
}
