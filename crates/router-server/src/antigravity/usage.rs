use super::text;
use serde_json::{Value, json};

#[must_use]
pub fn parse_model_quotas(body: &Value) -> serde_json::Map<String, Value> {
    let mut quotas = serde_json::Map::new();
    if let Some(models) = body.get("models").and_then(Value::as_object) {
        for (id, entry) in models {
            if entry.get("disabled").and_then(Value::as_bool) == Some(true)
                || entry.get("isInternal").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let info = entry.get("quotaInfo").cloned().unwrap_or(Value::Null);
            let Some(fraction) = info.get("remainingFraction").and_then(Value::as_f64) else {
                continue;
            };
            let f = fraction.clamp(0.0, 1.0);
            let name = text(entry, "displayName");
            let family = quota_family(&format!("{id} {name}"));
            quotas.insert(
                id.clone(),
                json!({
                    "family": family,
                    "familyLabel": quota_family_label(&family),
                    "displayName": if name.is_empty() { id.clone() } else { name },
                    "used": ((1.0 - f) * 10_000.0).round() / 100.0,
                    "total": 100.0,
                    "remaining": (f * 10_000.0).round() / 100.0,
                    "remainingPercentage": (f * 10_000.0).round() / 100.0,
                    "resetAt": info.get("resetTime").cloned().unwrap_or(Value::Null),
                }),
            );
        }
    }
    quotas
}

fn bucket_window(bucket: &Value) -> Option<bool> {
    // Some(true)=weekly, Some(false)=5h. OmniRoute: explicit
    // window, else bucketId/displayName text.
    let explicit = text(bucket, "window").to_ascii_lowercase();
    if explicit == "weekly" || explicit == "7d" {
        return Some(true);
    }
    if explicit == "5h" || explicit == "session" {
        return Some(false);
    }
    let label = format!(
        "{} {}",
        text(bucket, "bucketId"),
        text(bucket, "displayName")
    )
    .to_ascii_lowercase();
    if label.contains("weekly") || label.contains("7d") || label.contains("seven") {
        Some(true)
    } else if label.contains("5h") || label.contains("five") || label.contains("session") {
        Some(false)
    } else {
        None
    }
}

fn quota_family(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("argon") {
        "gemini_argon".into()
    } else if lower.contains("claude") || lower.contains("gpt") {
        "claude_gpt".into()
    } else if lower.contains("gemini") {
        "gemini".into()
    } else {
        // Unknown family keeps its slug so the UI parser
        // renders it instead of hiding the row.
        let slug: String = lower
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let slug = slug.trim_matches('_');
        if slug.is_empty() {
            super::PROVIDER_ID.into()
        } else {
            slug.into()
        }
    }
}

/// Human label for a quota family so usage UI/API consumers
/// never merge Gemini and Claude/GPT buckets (board slice 1).
fn quota_family_label(family: &str) -> &'static str {
    match family {
        "gemini" => "Gemini",
        "gemini_argon" => "Gemini Argon",
        "claude_gpt" => "Claude/GPT",
        _ => "Antigravity",
    }
}

fn parse_usage_bucket(
    bucket: &Value,
    name: &str,
    group_family: &str,
    quotas: &mut serde_json::Map<String, Value>,
) -> Option<Value> {
    if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    // Consumption nested under remaining{} upstream
    // (OmniRoute), flat accepted too.
    let remaining = bucket.get("remaining").cloned().unwrap_or(Value::Null);
    let fraction = remaining
        .get("remainingFraction")
        .and_then(Value::as_f64)
        .or_else(|| bucket.get("remainingFraction").and_then(Value::as_f64));
    let reset = remaining
        .get("resetTime")
        .cloned()
        .filter(|v| !v.is_null())
        .or_else(|| bucket.get("resetTime").cloned())
        .unwrap_or(Value::Null);
    let weekly = bucket_window(bucket)?;
    let fraction = fraction?;
    let f = fraction.clamp(0.0, 1.0);
    // Bucket text can name the family when the group
    // is generic (e.g. "All Models" > "Claude 5h"):
    // Gemini and Claude/GPT buckets stay separate.
    let bucket_text = format!(
        "{} {}",
        text(bucket, "bucketId"),
        text(bucket, "displayName")
    );
    let bucket_family = quota_family(&bucket_text);
    let family = if matches!(
        bucket_family.as_str(),
        "gemini" | "gemini_argon" | "claude_gpt"
    ) {
        bucket_family
    } else {
        group_family.to_string()
    };
    let out = json!({
        "window": if weekly { "weekly" } else { "5h" },
        "family": family,
        "familyLabel": quota_family_label(&family),
        "remainingFraction": f,
        "resetTime": reset,
    });
    let key = format!("{family}_{}", if weekly { "weekly" } else { "session" });
    quotas.entry(key).or_insert_with(|| {
        json!({
            "displayName": format!(
                "{} {}",
                if name.is_empty() { "Antigravity" } else { name },
                if weekly { "Weekly" } else { "5h" }
            ),
            "used": ((1.0 - f) * 10_000.0).round() / 100.0,
            "total": 100.0,
            "remaining": (f * 10_000.0).round() / 100.0,
            "remainingPercentage": (f * 10_000.0).round() / 100.0,
            "window": if weekly { "weekly" } else { "5h" },
            "family": family,
            "familyLabel": quota_family_label(&family),
            "resetAt": reset,
        })
    });
    Some(out)
}

#[must_use]
pub fn parse_usage(body: &Value, tier: &str) -> Value {
    // Groups at root or nested quotaSummary.groups
    // (OmniRoute extractSummaryGroups).
    let raw_groups = body
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| {
            body.pointer("/quotaSummary/groups")
                .and_then(Value::as_array)
                .cloned()
        })
        .unwrap_or_default();
    let mut groups: Vec<Value> = Vec::new();
    let mut quotas = serde_json::Map::new();
    for group in &raw_groups {
        let name = {
            let display = text(group, "displayName");
            if display.is_empty() {
                let gid = text(group, "groupId");
                if gid.is_empty() {
                    text(group, "id")
                } else {
                    gid
                }
            } else {
                display
            }
        };
        let group_family = quota_family(&name);
        let mut buckets_out: Vec<Value> = Vec::new();
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if let Some(out) = parse_usage_bucket(&bucket, &name, &group_family, &mut quotas) {
                buckets_out.push(out);
            }
        }
        if !buckets_out.is_empty() {
            groups.push(json!({
                "name": name,
                "family": group_family,
                "familyLabel": quota_family_label(&group_family),
                "buckets": buckets_out,
            }));
        }
    }
    let mut out = json!({
        "provider": super::PROVIDER_ID, "tier": tier,
        "plan": if tier.is_empty() { "Antigravity" } else { tier },
        "groups": groups, "quotas": quotas,
    });
    if out["quotas"]
        .as_object()
        .is_some_and(serde_json::Map::is_empty)
    {
        let keys: Vec<&str> = body
            .as_object()
            .map_or_else(Vec::new, |m| m.keys().map(String::as_str).collect());
        out["message"] = json!(format!(
            "Antigravity quota summary returned no quota windows \
             (response keys: {}); not zero usage",
            keys.join(",")
        ));
    }
    out
}
