//! Eval suites/runs store + grading (G5, Go evals parity).
//! Custom suites and runs persist as JSON blobs in
//! `evals.sqlite3` (0600, WAL/FULL); builtin suites ship as
//! embedded data and are never persisted, so a custom id can
//! never shadow one (routes refuse builtin ids first).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const MAX_CASES: usize = 200;
pub const MAX_REGEX: usize = 512;
pub const SNIPPET: usize = 240;

#[must_use]
pub fn builtin_suites() -> Vec<Value> {
    serde_json::from_str(include_str!("builtin.json")).unwrap_or_default()
}

#[must_use]
pub fn builtin_suite(id: &str) -> Option<Value> {
    builtin_suites()
        .into_iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Go `validateEvalCases` contract + suite fields. Returns
/// the normalized suite (ids generated when absent).
///
/// # Errors
/// First contract violation, Go message shapes.
pub fn validate_suite(input: &Value, now: &str) -> Result<Value, String> {
    let name = s(input, "name");
    if name.is_empty() {
        return Err("suite name is required".into());
    }
    if name.chars().count() > 200 {
        return Err("suite name is longer than 200 characters".into());
    }
    let description = s(input, "description");
    if description.chars().count() > 2000 {
        return Err("suite description is longer than 2000 characters".into());
    }
    let cases = input
        .get("cases")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if cases.is_empty() {
        return Err("at least one eval case is required".into());
    }
    if cases.len() > MAX_CASES {
        return Err("a suite carries at most 200 cases".into());
    }
    let mut out_cases = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        out_cases.push(validate_case(c, i + 1)?);
    }
    let id = s(input, "id");
    Ok(json!({
        "id": if id.is_empty() { random_id() } else { id },
        "name": name, "description": description, "source": "custom",
        "cases": out_cases, "createdAt": now, "updatedAt": now,
    }))
}

fn validate_case(c: &Value, n: usize) -> Result<Value, String> {
    let cname = s(c, "name");
    if cname.is_empty() {
        return Err(format!("case {n} is missing a name"));
    }
    if cname.chars().count() > 200 {
        return Err(format!("case {n} name is longer than 200 characters"));
    }
    let model = s(c, "model");
    if model.chars().count() > 300 {
        return Err(format!("case {n} model is longer than 300 characters"));
    }
    let messages = c
        .pointer("/input/messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if messages.is_empty() {
        return Err(format!("case {n} must include at least one message"));
    }
    if messages.len() > 32 {
        return Err(format!("case {n} carries more than 32 messages"));
    }
    for m in &messages {
        if s(m, "role").is_empty() || s(m, "content").is_empty() {
            return Err(format!(
                "case {n} has a message with an empty role or content"
            ));
        }
        if s(m, "role").chars().count() > 50 || s(m, "content").chars().count() > 20000 {
            return Err(format!("case {n} has an oversized message"));
        }
    }
    let max_tokens = c
        .pointer("/input/max_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if max_tokens != 0 && !(1..=8192).contains(&max_tokens) {
        return Err(format!("case {n} max_tokens is out of range 1..8192"));
    }
    let strategy = c
        .pointer("/expected/strategy")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(strategy, "exact" | "contains" | "regex") {
        return Err(format!(
            "case {n} strategy {strategy:?} is not one of exact|contains|regex"
        ));
    }
    let value = c
        .pointer("/expected/value")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if value.trim().is_empty() {
        return Err(format!("case {n} must include an expected value"));
    }
    if value.chars().count() > 20000 {
        return Err(format!(
            "case {n} expected value is longer than 20000 characters"
        ));
    }
    let tags = c
        .get("tags")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if tags.len() > 20
        || tags.iter().any(|t| {
            t.as_str()
                .is_none_or(|t| t.trim().is_empty() || t.chars().count() > 64)
        })
    {
        return Err(format!("case {n} has an empty or oversized tag"));
    }
    let mut case = c.clone();
    if s(c, "id").is_empty() {
        case["id"] = json!(random_id());
    }
    Ok(case)
}

fn random_id() -> String {
    use std::io::Read as _;
    let mut buf = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_err()
    {
        return format!("eval-{}", crate::now_ms());
    }
    buf[6] = (buf[6] & 0x0f) | 0x40;
    buf[8] = (buf[8] & 0x3f) | 0x80;
    let h: String = buf.iter().fold(String::new(), |mut o, b| {
        use std::fmt::Write as _;
        let _ = write!(o, "{b:02x}");
        o
    });
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Grade one output (Go `evaluateEvalCase`): exact,
/// case-insensitive contains, regex (≤512B, linear-time
/// crate), custom/unknown grade failed named, never pass.
#[must_use]
pub fn grade(case: &Value, output: &str) -> Value {
    let strategy = case
        .pointer("/expected/strategy")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let value = case
        .pointer("/expected/value")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (mut passed, mut error) = (false, String::new());
    match strategy {
        "exact" => passed = output == value,
        "contains" => {
            passed = output.to_lowercase().contains(&value.to_lowercase());
        }
        "regex" if value.len() > MAX_REGEX => {
            error = "regex pattern too large for safe evaluation".into();
        }
        "regex" => match regex::Regex::new(value) {
            Ok(re) => passed = re.is_match(output),
            Err(e) => error = format!("regex pattern rejected: {e}"),
        },
        "custom" => error = "custom strategy has no executable evaluator".into(),
        other => error = format!("unknown strategy: {other}"),
    }
    let snippet: String = output.chars().take(SNIPPET).collect();
    let mut result = json!({
        "caseId": s(case, "id"), "caseName": s(case, "name"),
        "passed": passed, "durationMs": 0, "actualSnippet": snippet,
    });
    if !error.is_empty() {
        result["error"] = json!(error);
    }
    result
}

pub struct Store {
    conn: rusqlite::Connection,
}

fn set_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

impl Store {
    #[must_use]
    pub fn db_path(data_dir: &Path) -> PathBuf {
        data_dir.join("evals.sqlite3")
    }

    /// Open (creating 0600) + schema.
    ///
    /// # Errors
    /// Present-but-unreadable DB or SQLite failure, named.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let path = Self::db_path(data_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if !path.exists() {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            options.open(&path).map_err(|e| e.to_string())?;
        }
        set_0600(&path);
        let conn = rusqlite::Connection::open(&path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000; \
             PRAGMA synchronous=FULL; \
             CREATE TABLE IF NOT EXISTS eval_suites (\
               id TEXT PRIMARY KEY, body TEXT NOT NULL, updated_at TEXT NOT NULL); \
             CREATE TABLE IF NOT EXISTS eval_runs (\
               id TEXT PRIMARY KEY, body TEXT NOT NULL, created_at TEXT NOT NULL);",
        )
        .map_err(|e| e.to_string())?;
        set_0600(&path.with_extension("sqlite3-wal"));
        set_0600(&path.with_extension("sqlite3-shm"));
        Ok(Self { conn })
    }

    /// # Errors
    /// SQLite failure.
    pub fn list_suites(&self) -> Result<Vec<Value>, String> {
        self.list("SELECT body FROM eval_suites ORDER BY updated_at DESC, id DESC")
    }

    /// # Errors
    /// SQLite failure.
    pub fn get_suite(&self, id: &str) -> Result<Option<Value>, String> {
        let row = self
            .conn
            .query_row("SELECT body FROM eval_suites WHERE id = ?1", [id], |r| {
                r.get::<_, String>(0)
            });
        match row {
            Ok(body) => Ok(serde_json::from_str(&body).ok()),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    /// # Errors
    /// SQLite failure.
    pub fn save_suite(&self, suite: &Value) -> Result<(), String> {
        // Preserve createdAt on update.
        let mut suite = suite.clone();
        if let Some(old) = self.get_suite(&s(&suite, "id"))?
            && let Some(created) = old.get("createdAt")
        {
            suite["createdAt"] = created.clone();
        }
        self.conn
            .execute(
                "INSERT INTO eval_suites (id, body, updated_at) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(id) DO UPDATE SET body = excluded.body, \
                 updated_at = excluded.updated_at",
                rusqlite::params![s(&suite, "id"), suite.to_string(), s(&suite, "updatedAt")],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// # Errors
    /// SQLite failure.
    pub fn delete_suite(&self, id: &str) -> Result<bool, String> {
        self.conn
            .execute("DELETE FROM eval_suites WHERE id = ?1", [id])
            .map(|n| n > 0)
            .map_err(|e| e.to_string())
    }

    /// # Errors
    /// SQLite failure.
    pub fn save_run(&self, run: &Value) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO eval_runs (id, body, created_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![s(run, "id"), run.to_string(), s(run, "createdAt")],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Newest runs first, bounded (Go limit clamp).
    ///
    /// # Errors
    /// SQLite failure.
    pub fn list_runs(&self, limit: i64) -> Result<Vec<Value>, String> {
        let limit = if limit <= 0 || limit > 200 { 20 } else { limit };
        let mut stmt = self
            .conn
            .prepare("SELECT body FROM eval_runs ORDER BY created_at DESC, id DESC LIMIT ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([limit], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.map(|r| {
            r.map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_str(&b).map_err(|e| e.to_string()))
        })
        .collect()
    }

    fn list(&self, sql: &str) -> Result<Vec<Value>, String> {
        let mut stmt = self.conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.map(|r| {
            r.map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_str(&b).map_err(|e| e.to_string()))
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_suites_and_grading() {
        let suites = builtin_suites();
        assert_eq!(suites.len(), 7);
        assert_eq!(
            suites
                .iter()
                .map(|s| s["cases"].as_array().map_or(0, Vec::len))
                .sum::<usize>(),
            44
        );
        let case = json!({"id":"c1","name":"n","expected":{"strategy":"contains","value":"PONG"}});
        assert_eq!(grade(&case, "say pong")["passed"], json!(true));
        let bad = json!({"id":"c2","name":"n","expected":{"strategy":"custom","value":"x"}});
        assert_eq!(grade(&bad, "x")["passed"], json!(false));
        let big =
            json!({"id":"c3","name":"n","expected":{"strategy":"regex","value":"a".repeat(513)}});
        assert!(
            grade(&big, "a")["error"]
                .as_str()
                .unwrap()
                .contains("too large")
        );
    }

    #[test]
    fn validate_caps() {
        let ok = json!({"name":"s","cases":[{"name":"c","input":{"messages":[{"role":"user","content":"hi"}]},"expected":{"strategy":"exact","value":"hi"}}]});
        assert!(validate_suite(&ok, "2026-01-01T00:00:00Z").is_ok());
        let mut many = ok.clone();
        many["cases"] = json!(vec![ok["cases"][0].clone(); 201]);
        assert!(
            validate_suite(&many, "t")
                .unwrap_err()
                .contains("at most 200")
        );
    }
}
