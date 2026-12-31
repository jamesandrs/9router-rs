use super::text;
use router_providers::zen_catalog::ModelDef;
use serde_json::Value;

/// Free-plan truth: Gemini Flash + GPT-OSS rows are the
/// free-tier roster; Claude/Pro rows need a paid tier.
/// Live `quotaInfo.remainingFraction` absence on free
/// accounts must not read as 0% (named in usage).
#[must_use]
pub fn is_free_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.contains("flash") || id.contains("gpt-oss")
}

/// Parse `fetchAvailableModels` (map or list shapes).
#[must_use]
pub fn parse_models(body: &Value) -> Vec<ModelDef> {
    let mut entries: Vec<(String, Value)> = Vec::new();
    match body.get("models") {
        Some(Value::Object(map)) => {
            for (id, value) in map {
                entries.push((id.clone(), value.clone()));
            }
        }
        Some(Value::Array(list)) => {
            for value in list {
                let id = text(value, "modelId");
                let id = if id.is_empty() { text(value, "id") } else { id };
                if !id.is_empty() {
                    entries.push((id, value.clone()));
                }
            }
        }
        _ => {}
    }
    // Selector groups are the user-visible list (OmniRoute
    // discovery): ids there count even when the models map
    // omits or stales them; tiered/default ids likewise.
    let mut seen: std::collections::BTreeSet<String> =
        entries.iter().map(|(id, _)| id.clone()).collect();
    let mut extra = |id: &str, entries: &mut Vec<(String, Value)>| {
        if !id.is_empty() && seen.insert(id.to_string()) {
            entries.push((id.to_string(), Value::Null));
        }
    };
    if let Some(sorts) = body.get("agentModelSorts").and_then(Value::as_array) {
        for sort in sorts {
            if let Some(groups) = sort.get("groups").and_then(Value::as_array) {
                for group in groups {
                    if let Some(ids) = group.get("modelIds").and_then(Value::as_array) {
                        for id in ids.iter().filter_map(Value::as_str) {
                            extra(id, &mut entries);
                        }
                    }
                }
            }
        }
    }
    if let Some(tiered) = body.get("tieredModelIds").and_then(Value::as_object) {
        for ids in tiered.values() {
            if let Some(ids) = ids.as_array() {
                for id in ids.iter().filter_map(Value::as_str) {
                    extra(id, &mut entries);
                }
            }
        }
    }
    extra(&text(body, "defaultAgentModelId"), &mut entries);
    entries.retain(|(_, entry)| {
        entry.get("disabled").and_then(Value::as_bool) != Some(true)
            && entry.get("isInternal").and_then(Value::as_bool) != Some(true)
    });
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
        .into_iter()
        .map(|(id, entry)| {
            let mut name = text(&entry, "displayName");
            if name.is_empty() {
                name.clone_from(&id);
            }
            ModelDef {
                paid: !is_free_model(&id),
                reasoning: entry
                    .get("supportsThinking")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || id.contains("claude")
                    || id.contains("pro")
                    || id.contains("thinking")
                    || id.starts_with("gemini-3")
                    || id.starts_with("gemini-2.5")
                    || id.starts_with("gpt-oss"),
                context_window: entry.get("maxTokens").and_then(Value::as_i64).unwrap_or(0),
                max_tokens: entry
                    .get("maxOutputTokens")
                    .or_else(|| entry.get("outputTokenLimit"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                input: vec!["text".into(), "image".into()],
                source: super::PROVIDER_ID.into(),
                id,
                name,
                ..ModelDef::default()
            }
        })
        .collect()
}

#[must_use]
pub fn static_free_models() -> Vec<ModelDef> {
    [
        ("gemini-3-flash", "Gemini 3 Flash"),
        ("gpt-oss-120b-medium", "GPT-OSS 120B"),
    ]
    .into_iter()
    .map(|(id, name)| ModelDef {
        id: id.into(),
        name: name.into(),
        source: super::PROVIDER_ID.into(),
        reasoning: true,
        context_window: if id.starts_with("gemini") {
            1_048_576
        } else {
            131_072
        },
        max_tokens: if id.starts_with("gemini") {
            65_536
        } else {
            32_768
        },
        input: vec!["text".into(), "image".into()],
        paid: false,
        ..ModelDef::default()
    })
    .collect()
}
