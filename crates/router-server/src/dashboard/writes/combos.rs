use serde_json::{Map, Value, json};

use super::outcome::{
    WriteOutcome, error, object_body, ok, ok_no_write, raw_object, raw_object_mut, str_field,
};
use super::rules::{apply_rules, normalize_rules};

/// Stored combo rows from raw `combos` (`[{name, models}]`).
fn combo_rows(raw: &Map<String, Value>) -> Vec<(String, Vec<String>)> {
    let Some(rows) = raw.get("combos").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(Value::as_object)
        .filter_map(|row| {
            let name = row.get("name")?.as_str()?.to_string();
            let models = row
                .get("models")
                .and_then(Value::as_array)
                .map_or_default(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
            Some((name, models))
        })
        .collect()
}

fn store_combo_rows(raw: &mut Map<String, Value>, rows: &[(String, Vec<String>)]) {
    raw.insert(
        "combos".to_string(),
        Value::Array(
            rows.iter()
                .map(|(name, models)| json!({ "name": name, "models": models }))
                .collect(),
        ),
    );
}

/// `normalizeComboModelIDs`: array, or JSON-array string;
/// entries are non-blank strings (verbatim) or legacy
/// `{fullModel}` / `{provider, model}` / `{model}` objects.
fn normalize_combo_models(value: &Value) -> Option<Vec<String>> {
    let items: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(items)) => items,
            _ => return None,
        },
        _ => return None,
    };
    let mut out = Vec::new();
    for item in &items {
        let id = match item {
            Value::String(text) if !text.trim().is_empty() => text.clone(),
            Value::Object(obj) => {
                if let Some(full) = obj.get("fullModel").and_then(Value::as_str) {
                    full.to_string()
                } else if let (Some(provider), Some(model)) = (
                    obj.get("provider").and_then(Value::as_str),
                    obj.get("model").and_then(Value::as_str),
                ) {
                    format!("{provider}/{model}")
                } else {
                    let model = obj.get("model").and_then(Value::as_str)?;
                    model.to_string()
                }
            }
            _ => return None,
        };
        if id.trim().is_empty() {
            return None;
        }
        out.push(id);
    }
    Some(out)
}

/// Alias-collision guard for combo names (Go 409 flat body).
fn alias_conflict(raw: &Map<String, Value>, name: &str) -> Option<WriteOutcome> {
    let aliases = raw_object(raw, "modelAliases")?;
    if !aliases.contains_key(name.trim()) {
        return None;
    }
    let detail = format!(
        "a model alias \"{}\" already resolves this name, and a combo is consulted before an alias, so the alias would be unreachable; rename one of them",
        name.trim()
    );
    Some(WriteOutcome {
        status: 409,
        body: json!({
            "error": detail,
            "code": "MODEL_ALIAS_CONFLICT",
            "name": name.trim(),
            "details": detail,
        }),
        raw: None,
    })
}

pub(super) fn combo_name_conflict(raw: &Map<String, Value>, alias: &str) -> Option<WriteOutcome> {
    if !combo_rows(raw).iter().any(|(name, _)| name == alias) {
        return None;
    }
    let detail = format!(
        "a combo named \"{alias}\" already answers to this name, and a bare request for \"{alias}\" is the combo, so the model alias would never be reached; rename one of them"
    );
    Some(WriteOutcome {
        status: 409,
        body: json!({
            "error": detail,
            "code": "COMBO_NAME_CONFLICT",
            "name": alias,
            "details": detail,
        }),
        raw: None,
    })
}

fn combo_meta<'a>(raw: &'a Map<String, Value>, name: &str) -> Option<&'a Map<String, Value>> {
    raw_object(raw, "comboMeta")?.get(name)?.as_object()
}

fn set_combo_strategy(raw: &mut Map<String, Value>, name: &str, strategy: &str) {
    // Go stores non-default strategies in settings
    // `comboStrategies` with a `fallbackStrategy` mirror;
    // the default leaves no entry.
    if strategy == "fallback" {
        if let Some(strategies) = raw
            .get_mut("comboStrategies")
            .and_then(Value::as_object_mut)
        {
            strategies.remove(name);
        }
        return;
    }
    let strategies = raw_object_mut(raw, "comboStrategies");
    let entry = raw_object_mut(strategies, name);
    entry.insert("strategy".to_string(), json!(strategy));
    entry.insert("fallbackStrategy".to_string(), json!(strategy));
}

/// Typed-field checks: wrong JSON types are Go decode
/// errors, before any field validation.
fn validate_combo_payload_types(payload: &Map<String, Value>) -> Option<WriteOutcome> {
    for key in ["name", "kind", "strategy", "customPrompt"] {
        if let Some(value) = payload.get(key)
            && !value.is_null()
            && !value.is_string()
        {
            return Some(error(400, "invalid JSON"));
        }
    }
    if let Some(codes) = payload.get("fallbackStatusCodes")
        && !codes.is_null()
        && (!codes.is_array()
            || codes
                .as_array()
                .is_some_and(|items| items.iter().any(|i| !i.is_i64())))
    {
        return Some(error(400, "invalid JSON"));
    }
    None
}

/// Payload `models`: absent/null keeps the stored list on
/// update (`None`) and starts empty on create.
fn parse_combo_models(
    payload: &Map<String, Value>,
    is_create: bool,
) -> Result<Option<Vec<String>>, Box<WriteOutcome>> {
    match payload.get("models") {
        None | Some(Value::Null) => Ok(if is_create { Some(Vec::new()) } else { None }),
        Some(value) => match normalize_combo_models(value) {
            Some(models) => Ok(Some(models)),
            None => Err(Box::new(error(400, "models must contain valid model IDs"))),
        },
    }
}

/// Payload `matchRules`, normalized when present.
fn parse_combo_rules(
    payload: &Map<String, Value>,
) -> Result<Option<Vec<Value>>, Box<WriteOutcome>> {
    match payload.get("matchRules") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => normalize_rules(value).map(Some),
    }
}

/// Payload `fallbackStatusCodes`, range-checked.
fn parse_fallback_codes(
    payload: &Map<String, Value>,
) -> Result<Option<Vec<i64>>, Box<WriteOutcome>> {
    match payload.get("fallbackStatusCodes") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut codes = Vec::new();
            for item in items {
                let code = item.as_i64().unwrap_or_default();
                if !(100..=599).contains(&code) {
                    return Err(Box::new(error(
                        400,
                        &format!("fallbackStatusCodes must be HTTP status codes, got {code}"),
                    )));
                }
                codes.push(code);
            }
            Ok(Some(codes))
        }
        Some(_) => Err(Box::new(error(400, "invalid JSON"))),
    }
}

/// Strategy: payload, else resolved existing, else fallback.
fn resolve_combo_strategy(
    payload: &Map<String, Value>,
    raw: &Map<String, Value>,
    existing: Option<&(String, Vec<String>)>,
) -> String {
    str_field(payload, "strategy")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            existing.and_then(|(old_name, _)| {
                raw_object(raw, "comboStrategies")
                    .and_then(|s| s.get(old_name))
                    .and_then(Value::as_object)
                    .and_then(|entry| entry.get("strategy"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        })
        .unwrap_or_else(|| "fallback".to_string())
}

/// Meta merge: `kind`/`customPrompt`/`matchRules`/
/// `fallbackStatusCodes` over the stored meta (`customPrompt`
/// always overwrites on update, a Go quirk); a rename
/// drops the old name's meta, an empty meta leaves none.
fn apply_combo_meta(
    next: &mut Map<String, Value>,
    raw: &Map<String, Value>,
    payload: &Map<String, Value>,
    existing: Option<&(String, Vec<String>)>,
    final_name: &str,
    rules: Option<Vec<Value>>,
    fallback_codes: Option<Vec<i64>>,
) {
    let mut meta = existing
        .and_then(|(old_name, _)| combo_meta(raw, old_name))
        .cloned()
        .unwrap_or_default();
    let kind = str_field(payload, "kind").unwrap_or_default();
    if !kind.is_empty() {
        meta.insert("kind".to_string(), json!(kind));
    }
    let custom_prompt = str_field(payload, "customPrompt").unwrap_or_default();
    if custom_prompt.is_empty() {
        meta.remove("customPrompt");
    } else {
        meta.insert("customPrompt".to_string(), json!(custom_prompt));
    }
    if let Some(rules) = rules {
        if rules.is_empty() {
            meta.remove("matchRules");
        } else {
            meta.insert("matchRules".to_string(), Value::Array(rules));
        }
    }
    if let Some(codes) = fallback_codes {
        if codes.is_empty() {
            meta.remove("fallbackStatusCodes");
        } else {
            meta.insert("fallbackStatusCodes".to_string(), json!(codes));
        }
    }
    if let Some((old_name, _)) = existing
        && *old_name != final_name
        && let Some(all) = next.get_mut("comboMeta").and_then(Value::as_object_mut)
    {
        all.remove(old_name);
    }
    if meta.is_empty() {
        if let Some(all) = next.get_mut("comboMeta").and_then(Value::as_object_mut) {
            all.remove(final_name);
        }
    } else {
        raw_object_mut(next, "comboMeta").insert(final_name.to_string(), Value::Object(meta));
    }
}

/// Shared create/update field handling. `existing` is the
/// stored row on update.
fn combo_write(
    raw: &Map<String, Value>,
    body: &str,
    existing: Option<&(String, Vec<String>)>,
) -> WriteOutcome {
    let Some(payload) = object_body(body) else {
        return error(400, "invalid JSON");
    };
    if let Some(outcome) = validate_combo_payload_types(&payload) {
        return outcome;
    }
    let name = str_field(&payload, "name").unwrap_or_default();
    let is_create = existing.is_none();
    if is_create && name.is_empty() {
        return error(400, "missing combo name");
    }
    let kind = str_field(&payload, "kind").unwrap_or_default();
    if is_create && kind == "variant" {
        return error(
            400,
            "variant combos are generated by POST /api/variants; use that endpoint",
        );
    }
    let final_name = if name.is_empty() {
        existing.map_or("", |(name, _)| name.as_str())
    } else {
        name
    }
    .to_string();
    let models = match parse_combo_models(&payload, is_create) {
        Ok(models) => models,
        Err(outcome) => return *outcome,
    };
    let rules = match parse_combo_rules(&payload) {
        Ok(rules) => rules,
        Err(outcome) => return *outcome,
    };
    let fallback_codes = match parse_fallback_codes(&payload) {
        Ok(codes) => codes,
        Err(outcome) => return *outcome,
    };
    if (is_create || final_name != existing.map_or("", |(name, _)| name.as_str()))
        && let Some(conflict) = alias_conflict(raw, &final_name)
    {
        return conflict;
    }
    let mut rows = combo_rows(raw);
    if is_create && rows.iter().any(|(name, _)| name == &final_name) {
        return error(
            500,
            &format!(
                "create combo {final_name}: constraint failed: UNIQUE constraint failed: combos.name (2067)"
            ),
        );
    }
    let final_models =
        models.unwrap_or_else(|| existing.map_or_else(Vec::new, |(_, models)| models.clone()));
    if is_create {
        rows.push((final_name.clone(), final_models));
    } else if let Some(row) = rows
        .iter_mut()
        .find(|(name, _)| Some(name.as_str()) == existing.map(|(n, _)| n.as_str()))
    {
        row.0.clone_from(&final_name);
        row.1 = final_models;
    }
    let mut next = raw.clone();
    store_combo_rows(&mut next, &rows);
    let strategy = resolve_combo_strategy(&payload, raw, existing);
    set_combo_strategy(&mut next, &final_name, &strategy);
    apply_combo_meta(
        &mut next,
        raw,
        &payload,
        existing,
        &final_name,
        rules,
        fallback_codes,
    );
    ok(json!({ "status": "ok", "id": final_name }), next)
}

/// `POST /api/combos`.
#[must_use]
pub fn combo_create(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    combo_write(raw, body, None)
}

/// `PUT /api/combos/{id}` (id is the combo name here).
#[must_use]
pub fn combo_update(raw: &Map<String, Value>, id: &str, body: &str) -> WriteOutcome {
    if id.is_empty() {
        return error(400, "missing combo id");
    }
    if object_body(body).is_none() {
        return error(400, "invalid JSON");
    }
    let rows = combo_rows(raw);
    let Some(existing) = rows.iter().find(|(name, _)| name == id) else {
        return error(404, "combo not found");
    };
    combo_write(raw, body, Some(existing))
}

/// `DELETE /api/combos/{id}`: no existence check in Go.
pub fn combo_delete(raw: &Map<String, Value>, id: &str) -> WriteOutcome {
    if id.is_empty() {
        return error(400, "missing combo id");
    }
    let mut next = raw.clone();
    let rows: Vec<(String, Vec<String>)> = combo_rows(raw)
        .into_iter()
        .filter(|(name, _)| name != id)
        .collect();
    store_combo_rows(&mut next, &rows);
    if let Some(all) = next.get_mut("comboMeta").and_then(Value::as_object_mut) {
        all.remove(id);
    }
    ok(json!({ "status": "ok", "id": id }), next)
}

fn stored_rules(raw: &Map<String, Value>, name: &str) -> Vec<Value> {
    combo_meta(raw, name)
        .and_then(|meta| meta.get("matchRules"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Rules for a smart run: payload `matchRules` when
/// present (null clears), else the stored rules.
fn smart_rules(
    raw: &Map<String, Value>,
    name: &str,
    payload: &Map<String, Value>,
) -> Result<Vec<Value>, Box<WriteOutcome>> {
    match payload.get("matchRules") {
        None => Ok(stored_rules(raw, name)),
        Some(Value::Null) => Ok(Vec::new()),
        Some(value) => normalize_rules(value),
    }
}

/// Merged smart members with their diff vs the stored list.
struct SmartMerge {
    merged: Vec<String>,
    added: Vec<String>,
    removed: Vec<String>,
}

/// Merge claimed members into the stored list:
/// hand-pinned members (not claimed by any rule, present
/// in stored list) stay; claimed join; unclaimed rule
/// members from the previous claim set leave. Without a
/// stored claim set, preview diffs claimed vs members
/// directly.
fn smart_member_merge(
    raw: &Map<String, Value>,
    name: &str,
    members: &[String],
    claimed: &[String],
) -> SmartMerge {
    let previous_claimed: Vec<String> = combo_meta(raw, name)
        .and_then(|meta| meta.get("claimed"))
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });
    let mut merged: Vec<String> = members
        .iter()
        .filter(|member| {
            !previous_claimed.iter().any(|c| c == *member) || claimed.iter().any(|c| c == *member)
        })
        .cloned()
        .collect();
    for candidate in claimed {
        if !merged.iter().any(|m| m == candidate) {
            merged.push(candidate.clone());
        }
    }
    let added: Vec<String> = merged
        .iter()
        .filter(|m| !members.iter().any(|old| old == *m))
        .cloned()
        .collect();
    let removed: Vec<String> = members
        .iter()
        .filter(|m| !merged.iter().any(|new| new == *m))
        .cloned()
        .collect();
    SmartMerge {
        merged,
        added,
        removed,
    }
}

/// Smart load: persist merged members + rules + claim
/// set, or report unchanged without writing.
fn smart_load(
    raw: &Map<String, Value>,
    rows: &[(String, Vec<String>)],
    name: &str,
    members: &[String],
    merge: &SmartMerge,
    rules: Vec<Value>,
    claimed: &[String],
) -> WriteOutcome {
    if merge.added.is_empty() && merge.removed.is_empty() {
        return ok_no_write(json!({
            "combo": name,
            "added": [],
            "removed": [],
            "models": members,
            "changed": false,
        }));
    }
    let mut next = raw.clone();
    let mut rows = rows.to_vec();
    if let Some(row) = rows.iter_mut().find(|(row_name, _)| row_name == name) {
        row.1.clone_from(&merge.merged);
    }
    store_combo_rows(&mut next, &rows);
    let meta = raw_object_mut(raw_object_mut(&mut next, "comboMeta"), name);
    if rules.is_empty() {
        meta.remove("matchRules");
    } else {
        meta.insert("matchRules".to_string(), Value::Array(rules));
    }
    meta.insert("claimed".to_string(), json!(claimed));
    ok(
        json!({
            "combo": name,
            "added": merge.added,
            "removed": merge.removed,
            "models": merge.merged,
            "changed": true,
        }),
        next,
    )
}

/// Smart preview/load shared core. `candidates` are the
/// catalog ids rules can claim (bare ids, as published).
#[must_use]
pub fn combo_smart(
    raw: &Map<String, Value>,
    id: &str,
    body: &str,
    candidates: &[String],
    load: bool,
) -> WriteOutcome {
    if id.is_empty() {
        return error(400, "missing combo id");
    }
    let rows = combo_rows(raw);
    let Some((name, members)) = rows
        .iter()
        .find(|(name, _)| name == id)
        .map(|(name, members)| (name.clone(), members.clone()))
    else {
        return error(404, "combo not found");
    };
    let payload = if body.trim().is_empty() {
        Map::new()
    } else {
        match object_body(body) {
            Some(map) => map,
            None => return error(400, "failed to read body"),
        }
    };
    let rules = match smart_rules(raw, &name, &payload) {
        Ok(rules) => rules,
        Err(outcome) => return *outcome,
    };
    let (claimed, report) = apply_rules(&rules, candidates);
    let merge = smart_member_merge(raw, &name, &members, &claimed);
    if !load {
        let null_if_empty = |items: &[String]| {
            if items.is_empty() {
                Value::Null
            } else {
                json!(items)
            }
        };
        let _ = null_if_empty;
        return ok_no_write(json!({
            "combo": name,
            "candidates": candidates.len(),
            "models": merge.merged,
            "added": merge.added,
            "removed": merge.removed,
            "rules": report,
        }));
    }
    smart_load(raw, &rows, &name, &members, &merge, rules, &claimed)
}

/// `POST /api/combos/reconcile[?id=]`: apply stored rules to
/// every combo (or one); unknown id is not an error.
pub fn combo_reconcile(
    raw: &Map<String, Value>,
    id: Option<&str>,
    candidates: &[String],
) -> WriteOutcome {
    let mut next = raw.clone();
    let mut reconciled = 0;
    let mut added_all: Vec<String> = Vec::new();
    let mut removed_all: Vec<String> = Vec::new();
    let names: Vec<String> = combo_rows(raw)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| id.is_none_or(|wanted| wanted.trim() == name))
        .collect();
    for name in names {
        if stored_rules(&next, &name).is_empty() {
            continue;
        }
        let outcome = combo_smart(&next, &name, "{}", candidates, true);
        if let Some(updated) = outcome.raw {
            reconciled += 1;
            if let Some(added) = outcome.body.get("added").and_then(Value::as_array) {
                added_all.extend(added.iter().filter_map(Value::as_str).map(str::to_string));
            }
            if let Some(removed) = outcome.body.get("removed").and_then(Value::as_array) {
                removed_all.extend(removed.iter().filter_map(Value::as_str).map(str::to_string));
            }
            next = updated;
        }
    }
    let null_if_empty = |items: &[String]| {
        if items.is_empty() {
            Value::Null
        } else {
            json!(items)
        }
    };
    let _ = null_if_empty;
    let body = json!({
        "status": "ok",
        "reconciled": reconciled,
        "added": added_all,
        "removed": removed_all,
    });
    if reconciled == 0 {
        ok_no_write(body)
    } else {
        ok(body, next)
    }
}
