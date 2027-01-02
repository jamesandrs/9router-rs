use std::collections::BTreeMap;

use router_providers::models_sync::LANES;
use serde_json::{Map, Value};

// ---------- dead/unsupported model strip + replace ----------
//
// Jayden: dead models are removed from every option surface and
// replaced in stored lists with a currently supported model —
// never shown as unavailable/struck-through. This runs on every
// successful provider sync and once on load (against the cached
// synced lists). Safety: a lane only judges entries once it has
// a successful sync (`synced_at_ms`); the static fallback never
// prunes (Kilo's static list is empty and would wipe stored
// state). A bare id is only judged dead when BOTH lanes have
// synced, since it could belong to the unsynced lane. Disabled
// but still-synced models are supported and stay; replacement
// candidates prefer enabled (not disabled) models.

/// Lane spellings that may prefix a stored model id / key a
/// `disabledModels` bucket, per canonical lane.
fn lane_spellings(lane: &str) -> &'static [&'static str] {
    match lane {
        "opencode" => &["oc", "opencode", "zen"],
        _ => &["kc", "kilocode", "kilo"],
    }
}

/// Heal a stored `Antigravity` model id to the
/// canonical `agy/` prefix (legacy `ag/`,
/// `antigravity/`, `antigravity-cli/` spellings).
#[must_use]
pub fn heal_model_id(entry: &str) -> String {
    let entry = entry.trim();
    ["ag/", "antigravity/", "antigravity-cli/"]
        .iter()
        .find_map(|prefix| entry.strip_prefix(prefix))
        .map_or_else(|| entry.to_string(), |rest| format!("agy/{rest}"))
}

/// Removed-provider spellings (`CodeBuddy` CN/Intl, dropped
/// in favour of `WorkBuddy` only): stored refs are dead on
/// load like a synced-out model — pruned/replaced, never
/// dialed, and the prefixes stay reserved elsewhere so a
/// custom node cannot claim and resurrect them.
fn is_removed_prefix(prefix: &str) -> bool {
    matches!(
        prefix,
        "codebuddy-cn" | "cbcn" | "codebuddy-intl" | "cbai" | "cd"
    )
}

fn lane_of_prefix(prefix: &str) -> Option<&'static str> {
    LANES
        .into_iter()
        .find(|lane| lane_spellings(lane).contains(&prefix))
}

/// Currently supported models per lane: `Some(ids)` only for a
/// lane with a successful sync on record. Custom nodes (C2a)
/// key by model prefix with bare upstream ids, same rule:
/// judged only after the node's first successful sync.
#[derive(Debug, Clone, Default)]
pub struct SupportedModels {
    pub lanes: BTreeMap<String, Option<Vec<String>>>,
    pub custom: BTreeMap<String, Option<Vec<String>>>,
}

/// What one prune pass changed (counts only; ids never logged).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneCounts {
    pub disabled_removed: usize,
    pub combo_replaced: usize,
    pub combo_removed: usize,
    pub alias_removed: usize,
    pub deprecation_removed: usize,
    pub allowlist_keys_changed: usize,
}

impl PruneCounts {
    #[must_use]
    pub fn raw_changed(&self) -> bool {
        self.disabled_removed
            + self.combo_replaced
            + self.combo_removed
            + self.alias_removed
            + self.deprecation_removed
            > 0
    }
}

enum Verdict {
    Supported,
    Dead,
    /// Cannot judge yet (owning lane never synced): keep.
    Unknown,
}

impl SupportedModels {
    fn lane_ids(&self, lane: &str) -> Option<&[String]> {
        self.lanes.get(lane).and_then(Option::as_deref)
    }

    fn in_lane(&self, lane: &str, bare: &str) -> Verdict {
        match self.lane_ids(lane) {
            None => Verdict::Unknown,
            Some(ids) if ids.iter().any(|id| id == bare) => Verdict::Supported,
            Some(_) => Verdict::Dead,
        }
    }

    /// Judge one stored entry: lane-prefixed, `combo/<name>`, or
    /// bare (Kilo ids themselves contain `/`, so only a known
    /// lane/combo prefix splits).
    fn verdict(&self, entry: &str, combo_names: &[String]) -> Verdict {
        let entry = entry.trim();
        if entry.is_empty() {
            return Verdict::Dead;
        }
        if let Some((prefix, rest)) = entry.split_once('/') {
            if prefix == "combo" {
                return if combo_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(rest))
                {
                    Verdict::Supported
                } else {
                    Verdict::Dead
                };
            }
            if is_removed_prefix(prefix) {
                return Verdict::Dead;
            }
            if let Some(lane) = lane_of_prefix(prefix) {
                // Kilo ids contain slashes: `kc/reflection/beam`
                // rest is the full bare id; also accept a suffix
                // match like failover resolution does.
                return match self.in_lane(lane, rest) {
                    Verdict::Dead => {
                        let suffix = format!("/{rest}");
                        match self.lane_ids(lane) {
                            Some(ids) if ids.iter().any(|id| id.ends_with(&suffix)) => {
                                Verdict::Supported
                            }
                            _ => Verdict::Dead,
                        }
                    }
                    other => other,
                };
            }
            // Known non-lane provider prefixes (OAuth/builtin):
            // this store only judges Zen/Kilo + custom nodes,
            // so kr/ag/etc. are Unknown, never dead Kilo ids.
            if matches!(
                prefix,
                "kr" | "kiro"
                    | "ag"
                    | "agy"
                    | "antigravity"
                    | "antigravity-cli"
                    | "gemini"
                    | "google"
                    | "cf"
                    | "cloudflare-ai"
                    | "glm"
                    | "zai"
                    | "ollama"
                    | "ollama-local"
                    | "ovh"
                    | "ovhcloud"
                    | "ollama-cloud"
                    | "tokenharbor"
                    | "th"
                    | "qoder"
                    | "qd"
                    | "workbuddy"
                    | "wb"
                    | "copilot"
                    | "claude"
                    | "codex"
                    | "xai"
                    | "gitlab"
            ) {
                return Verdict::Unknown;
            }
            if let Some(ids) = self.custom.get(prefix) {
                return match ids {
                    None => Verdict::Unknown,
                    Some(ids) if ids.iter().any(|id| id == rest) => Verdict::Supported,
                    Some(_) => Verdict::Dead,
                };
            }
        }
        // Bare: supported if either synced lane lists it; dead
        // only when both lanes have synced and neither does.
        let mut unknown = false;
        for lane in LANES {
            match self.in_lane(lane, entry) {
                Verdict::Supported => return Verdict::Supported,
                Verdict::Unknown => unknown = true,
                Verdict::Dead => {}
            }
        }
        if unknown {
            Verdict::Unknown
        } else {
            Verdict::Dead
        }
    }

    /// First supported replacement for a dead entry: same lane
    /// (from its prefix, else inferred from the id shape), first
    /// enabled model there; else first routable (Zen, then Kilo).
    /// The entry's prefix spelling is preserved. `None` when no
    /// lane has a synced model to offer.
    fn replacement(&self, entry: &str, disabled: &BTreeMap<String, Vec<String>>) -> Option<String> {
        let entry = entry.trim();
        // Removed provider: no same-lane candidate exists
        // and silently rerouting onto a free lane would
        // change what the operator stored — remove /
        // fail closed instead.
        if let Some((prefix, _)) = entry.split_once('/')
            && is_removed_prefix(prefix)
        {
            return None;
        }
        // Dead custom member: first supported model of the
        // SAME node (prefix spelling preserved, disabled
        // deprioritized), else removed — never silently
        // swapped onto a free lane.
        if let Some((prefix, _)) = entry.split_once('/')
            && let Some(ids) = self.custom.get(prefix).and_then(Option::as_deref)
        {
            let off = disabled.get(prefix).map_or(&[][..], Vec::as_slice);
            let pick = ids
                .iter()
                .find(|id| !off.contains(id))
                .or_else(|| ids.first())?;
            return Some(format!("{prefix}/{pick}"));
        }
        if let Some((prefix, _)) = entry.split_once('/')
            && self.custom.contains_key(prefix)
        {
            // Node known but never synced (or synced empty):
            // no same-node candidate exists.
            return None;
        }
        let (prefix, bare) = match entry.split_once('/') {
            Some((prefix, rest)) if lane_of_prefix(prefix).is_some() => (Some(prefix), rest),
            // A dead combo/<name> has no lane: first routable.
            Some(("combo", _)) => (None, ""),
            _ => (None, entry),
        };
        let inferred = prefix.and_then(lane_of_prefix).or_else(|| {
            if bare.ends_with("-free") || bare == "big-pickle" {
                Some("opencode")
            } else if bare.contains(":free") || bare.contains('/') {
                Some("kilocode")
            } else {
                None
            }
        });
        let order: Vec<&str> = match inferred {
            Some(lane) => LANES
                .into_iter()
                .filter(|l| *l == lane)
                .chain(LANES.into_iter().filter(|l| *l != lane))
                .collect(),
            None => LANES.into_iter().collect(),
        };
        for lane in order {
            let Some(ids) = self.lane_ids(lane) else {
                continue;
            };
            let off = disabled.get(lane).map_or(&[][..], Vec::as_slice);
            let pick = ids
                .iter()
                .find(|id| !off.contains(id))
                .or_else(|| ids.first());
            if let Some(id) = pick {
                return Some(match prefix {
                    Some(prefix) if lane_of_prefix(prefix) == Some(lane) => {
                        format!("{prefix}/{id}")
                    }
                    _ => id.clone(),
                });
            }
        }
        None
    }
}

/// Disabled bare ids per canonical lane from raw config.
fn disabled_by_lane(raw: &Map<String, Value>) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(buckets) = raw.get("disabledModels").and_then(Value::as_object) else {
        return out;
    };
    for lane in LANES {
        let mut ids = Vec::new();
        for spelling in lane_spellings(lane) {
            if let Some(list) = buckets.get(*spelling).and_then(Value::as_array) {
                for id in list.iter().filter_map(Value::as_str) {
                    let bare = id
                        .trim()
                        .split_once('/')
                        .filter(|(prefix, _)| lane_of_prefix(prefix) == Some(lane))
                        .map_or(id.trim(), |(_, rest)| rest);
                    if !bare.is_empty() && !ids.iter().any(|seen| seen == bare) {
                        ids.push(bare.to_string());
                    }
                }
            }
        }
        out.insert(lane.to_string(), ids);
    }
    // Custom buckets key by node prefix; entries may be bare
    // or `prefix/bare` (the inventory toggle writes prefixed).
    for (bucket, list) in buckets {
        if lane_of_prefix(bucket).is_some() || matches!(bucket.as_str(), "combos" | "combo") {
            continue;
        }
        let Some(ids) = list.as_array() else {
            continue;
        };
        let bare_ids: Vec<String> = ids
            .iter()
            .filter_map(Value::as_str)
            .map(|id| {
                id.trim()
                    .strip_prefix(&format!("{bucket}/"))
                    .unwrap_or_else(|| id.trim())
                    .to_string()
            })
            .filter(|id| !id.is_empty())
            .collect();
        out.insert(bucket.clone(), bare_ids);
    }
    out
}

/// Combo names in raw config (the `combo/<name>` universe).
#[must_use]
pub fn combo_names(raw: &Map<String, Value>) -> Vec<String> {
    raw.get("combos")
        .and_then(Value::as_array)
        .map_or_default(|combos| {
            combos
                .iter()
                .filter_map(|combo| combo.get("name").and_then(Value::as_str))
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect()
        })
}

/// Remove dead `disabledModels` ids in place; empty buckets drop.
fn prune_disabled(
    raw: &mut Map<String, Value>,
    supported: &SupportedModels,
    names: &[String],
    counts: &mut PruneCounts,
) {
    // Heal legacy Antigravity disabled buckets/ids.
    if let Some(buckets) = raw.get_mut("disabledModels").and_then(Value::as_object_mut) {
        for legacy in ["ag", "agy", "antigravity"] {
            if let Some(list) = buckets.remove(legacy) {
                counts.disabled_removed += 1;
                let entry = buckets
                    .entry("antigravity-cli".to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let (Value::Array(dst), Value::Array(src)) = (entry, list) {
                    for item in src {
                        if !dst.contains(&item) {
                            dst.push(item);
                        }
                    }
                }
            }
        }
        if let Some(list) = buckets
            .get_mut("antigravity-cli")
            .and_then(Value::as_array_mut)
        {
            for item in list.iter_mut() {
                if let Some(text) = item.as_str() {
                    let healed = heal_model_id(text);
                    if healed != text.trim() {
                        *item = Value::String(healed);
                    }
                }
            }
        }
    }
    if let Some(buckets) = raw.get_mut("disabledModels").and_then(Value::as_object_mut) {
        let mut empty_buckets = Vec::new();
        for (bucket, list) in buckets.iter_mut() {
            if is_removed_prefix(bucket) {
                if let Some(ids) = list.as_array() {
                    counts.disabled_removed += ids.len();
                }
                empty_buckets.push(bucket.clone());
                continue;
            }
            let Some(ids) = list.as_array_mut() else {
                continue;
            };
            let before = ids.len();
            ids.retain(|id| {
                !id.as_str().is_some_and(|id| {
                    id.trim()
                        .split_once('/')
                        .is_some_and(|(prefix, _)| is_removed_prefix(prefix))
                })
            });
            if let Some(lane) = lane_of_prefix(bucket) {
                if supported.lane_ids(lane).is_some() {
                    ids.retain(|id| {
                        id.as_str().is_some_and(|id| {
                            let bare = id
                                .trim()
                                .split_once('/')
                                .filter(|(prefix, _)| lane_of_prefix(prefix) == Some(lane))
                                .map_or(id.trim(), |(_, rest)| rest);
                            matches!(supported.in_lane(lane, bare), Verdict::Supported)
                        })
                    });
                }
            } else if let Some(Some(supported_ids)) = supported.custom.get(bucket) {
                let prefix = format!("{bucket}/");
                ids.retain(|id| {
                    id.as_str().is_some_and(|id| {
                        let bare = id.trim().strip_prefix(&prefix).unwrap_or_else(|| id.trim());
                        supported_ids.iter().any(|seen| seen == bare)
                    })
                });
            } else if bucket == "combos" || bucket == "combo" {
                ids.retain(|id| {
                    id.as_str().is_some_and(|id| {
                        names
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(id.trim()))
                    })
                });
            }
            counts.disabled_removed += before - ids.len();
            if ids.is_empty() {
                empty_buckets.push(bucket.clone());
            }
        }
        for bucket in empty_buckets {
            buckets.remove(&bucket);
        }
    }
}

/// Heal legacy `Antigravity` deprecation rows to the
/// canonical provider id / `agy/` model prefix.
fn heal_deprecation_rows(rows: &mut Map<String, Value>) {
    for row in rows.values_mut() {
        if matches!(
            row.get("provider").and_then(Value::as_str),
            Some("antigravity" | "ag" | "agy")
        ) && let Some(obj) = row.as_object_mut()
        {
            obj.insert(
                "provider".to_string(),
                Value::String("antigravity-cli".into()),
            );
            if let Some(model) = obj.get("model").and_then(Value::as_str) {
                let healed = heal_model_id(model);
                if healed != model.trim() {
                    obj.insert("model".to_string(), Value::String(healed));
                }
            }
        }
    }
}

/// Strip/replace dead entries in raw config in place:
/// `disabledModels` dead ids removed, combo members replaced
/// with the first supported same-lane model (deduped, order
/// preserved; removed when nothing supported exists — a combo
/// may be left with an empty model list, never a dead member),
/// aliases to dead targets and deprecations for dead models
/// removed.
pub fn prune_raw(raw: &mut Map<String, Value>, supported: &SupportedModels) -> PruneCounts {
    let mut counts = PruneCounts::default();
    let names = combo_names(raw);
    // Disabled first: replacement candidates read the pruned set.
    prune_disabled(raw, supported, &names, &mut counts);
    let disabled = disabled_by_lane(raw);
    // Combo members: dead -> supported replacement in place.
    if let Some(combos) = raw.get_mut("combos").and_then(Value::as_array_mut) {
        for combo in combos.iter_mut() {
            let Some(models) = combo
                .as_object_mut()
                .and_then(|obj| obj.get_mut("models"))
                .and_then(Value::as_array_mut)
            else {
                continue;
            };
            let mut next: Vec<Value> = Vec::new();
            for model in models.iter() {
                let Some(entry) = model.as_str() else {
                    continue;
                };
                let kept = match supported.verdict(entry, &names) {
                    Verdict::Supported | Verdict::Unknown => {
                        let healed = heal_model_id(entry);
                        if healed != entry.trim() {
                            counts.combo_replaced += 1;
                        }
                        Some(healed)
                    }
                    Verdict::Dead => {
                        if let Some(replacement) = supported.replacement(entry, &disabled) {
                            counts.combo_replaced += 1;
                            Some(replacement)
                        } else {
                            counts.combo_removed += 1;
                            None
                        }
                    }
                };
                if let Some(id) = kept
                    && !next.iter().any(|seen| seen.as_str() == Some(id.as_str()))
                {
                    next.push(Value::String(id));
                }
            }
            *models = next;
        }
    }
    // Aliases whose target is dead.
    if let Some(aliases) = raw.get_mut("modelAliases").and_then(Value::as_object_mut) {
        for target in aliases.values_mut() {
            if let Some(text) = target.as_str() {
                let healed = heal_model_id(text);
                if healed != text.trim() {
                    counts.alias_removed += 1;
                    *target = Value::String(healed);
                }
            }
        }
        let before = aliases.len();
        aliases.retain(|key, target| {
            if is_removed_prefix(key.trim()) {
                return false;
            }
            target.as_str().is_none_or(|target| {
                let target =
                    serde_json::from_str::<String>(target).unwrap_or_else(|_| target.to_string());
                !matches!(supported.verdict(&target, &names), Verdict::Dead)
            })
        });
        counts.alias_removed += before - aliases.len();
    }
    // Deprecations for models the provider no longer offers.
    if let Some(rows) = raw
        .get_mut("modelDeprecations")
        .and_then(Value::as_object_mut)
    {
        heal_deprecation_rows(rows);
        let before = rows.len();
        rows.retain(|_, row| {
            let provider = row
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let model = row.get("model").and_then(Value::as_str).unwrap_or_default();
            if is_removed_prefix(provider) {
                return false;
            }
            if let Some(lane) = lane_of_prefix(provider) {
                return !matches!(supported.in_lane(lane, model.trim()), Verdict::Dead);
            }
            if let Some(Some(ids)) = supported.custom.get(provider) {
                let bare = model
                    .trim()
                    .strip_prefix(&format!("{provider}/"))
                    .unwrap_or_else(|| model.trim());
                return ids.iter().any(|seen| seen == bare);
            }
            true
        });
        counts.deprecation_removed += before - rows.len();
    }
    counts
}

/// Prune one key allowlist. Dead entries drop when a supported
/// entry remains; when every entry is dead the list is replaced
/// with the first supported model — never emptied, because an
/// empty allowlist means "all models". A dead custom entry
/// instead fails closed with the `{prefix}/__deleted__`
/// sentinel (C2a): an allowlist scoped to a custom provider
/// must not silently widen onto a free lane, and the sentinel
/// matches no synced model. `None` = unchanged.
#[must_use]
pub fn prune_allowlist(
    list: &[String],
    supported: &SupportedModels,
    names: &[String],
    disabled: &BTreeMap<String, Vec<String>>,
) -> Option<Vec<String>> {
    if list.is_empty() {
        return None;
    }
    let mut kept: Vec<String> = Vec::new();
    let mut first_dead: Option<String> = None;
    let mut first_dead_custom: Option<String> = None;
    for entry in list {
        match supported.verdict(entry, names) {
            Verdict::Supported | Verdict::Unknown => {
                let id = heal_model_id(entry);
                if !kept.contains(&id) {
                    kept.push(id);
                }
            }
            Verdict::Dead => {
                if first_dead.is_none() {
                    first_dead = Some(entry.clone());
                }
                if first_dead_custom.is_none()
                    && let Some((prefix, _)) = entry.trim().split_once('/')
                    && supported.custom.contains_key(prefix)
                {
                    first_dead_custom = Some(prefix.to_string());
                }
            }
        }
    }
    let Some(dead) = first_dead else {
        // Heal-only change (legacy prefix) still persists.
        return if kept == list { None } else { Some(kept) };
    };
    if kept.is_empty() {
        if let Some(prefix) = first_dead_custom {
            kept.push(format!("{prefix}/__deleted__"));
        } else if let Some(replacement) = supported.replacement(&dead, disabled) {
            kept.push(replacement);
        } else {
            // Fail closed: empty allowlist means allow-all.
            kept.push("__deleted__".to_string());
        }
    }
    if kept == list { None } else { Some(kept) }
}

/// Disabled map for allowlist replacement candidates.
#[must_use]
pub fn disabled_map(raw: &Map<String, Value>) -> BTreeMap<String, Vec<String>> {
    disabled_by_lane(raw)
}
