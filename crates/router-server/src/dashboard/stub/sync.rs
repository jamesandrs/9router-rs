use super::probe::strip_lane_prefix;
use serde_json::{Map, Value};

// ---------- catalog sync ----------

/// Which lanes a `?provider=` sync/refresh targets.
/// `None` = unknown provider (Go-shaped error at the edge).
#[must_use]
pub fn sync_lanes(provider: &str) -> Option<Vec<&'static str>> {
    match provider.trim() {
        "" => Some(vec!["opencode", "kilocode"]),
        "opencode" | "oc" | "zen" => Some(vec!["opencode"]),
        "kilocode" | "kc" | "kilo" => Some(vec!["kilocode"]),
        _ => None,
    }
}

/// Clear deprecation records for models a lane still lists;
/// returns `(new raw, revived count)`. Records are keyed
/// `"<provider>/<model>"` with `{provider, model}` rows
/// (the deprecations read shape).
#[must_use]
pub fn clear_live_deprecations(
    raw: &Map<String, Value>,
    lane: &str,
    live_ids: &[String],
) -> (Option<Map<String, Value>>, usize) {
    let Some(rows) = raw.get("modelDeprecations").and_then(Value::as_object) else {
        return (None, 0);
    };
    // Lane spellings, or a custom node prefix verbatim (C2a;
    // never fall through to the Kilo spellings).
    let spellings: Vec<&str> = match lane {
        "opencode" => vec!["opencode", "oc", "zen"],
        "kilocode" => vec!["kilocode", "kc", "kilo"],
        prefix => vec![prefix],
    };
    let mut kept = Map::new();
    let mut revived = 0;
    for (key, row) in rows {
        let provider = row
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let model = row.get("model").and_then(Value::as_str).unwrap_or_default();
        let live = spellings.contains(&provider)
            && live_ids
                .iter()
                .any(|id| id == model || strip_lane_prefix(id) == strip_lane_prefix(model));
        if live {
            revived += 1;
        } else {
            kept.insert(key.clone(), row.clone());
        }
    }
    if revived == 0 {
        return (None, 0);
    }
    let mut next = raw.clone();
    if kept.is_empty() {
        next.remove("modelDeprecations");
    } else {
        next.insert("modelDeprecations".to_string(), Value::Object(kept));
    }
    (Some(next), revived)
}
