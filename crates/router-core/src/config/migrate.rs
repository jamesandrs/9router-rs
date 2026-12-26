//! Vault sealing/migration of stored credential slots.
//! Split from `config_store.rs` (slice C); moves only.

use std::path::Path;

use super::load::load_from_bytes;
use super::save::{config_file, write_file_0600};
use super::types::{StoredConfig, VaultState};

use crate::vault::Vault;
use serde_json::{Map as JsonMap, Value as JsonValue};

/// Sibling sealed-pair keys for the Kilo slot.
pub const KILO_WRAPPED_DEK: &str = "kiloApiKeyWrappedDek";
pub const KILO_CIPHERTEXT: &str = "kiloApiKeyCiphertext";

pub(super) fn sealed_pair<'a>(
    map: &'a JsonMap<String, JsonValue>,
    wrapped_key: &str,
    ciphertext_key: &str,
) -> Option<(&'a str, &'a str)> {
    let wrapped = map.get(wrapped_key).and_then(JsonValue::as_str)?;
    let ciphertext = map.get(ciphertext_key).and_then(JsonValue::as_str)?;
    (!wrapped.is_empty() && !ciphertext.is_empty()).then_some((wrapped, ciphertext))
}

fn plaintext_slot<'a>(map: &'a JsonMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(JsonValue::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// Sealed credential slots in the on-disk config (0 when
/// absent/unparseable). `.env` generation consults this:
/// existing sealed material must never get an invented
/// master key (see `config::env`).
#[must_use]
pub fn sealed_slot_count(data_dir: &Path) -> usize {
    let Ok(content) = std::fs::read(config_file(data_dir)) else {
        return 0;
    };
    let Ok(JsonValue::Object(raw)) = serde_json::from_slice::<JsonValue>(&content) else {
        return 0;
    };
    vault_counts(&raw).0
}

/// Slot counts over a raw config map: `(sealed, plaintext)`
/// across the Kilo slot and every local upstream carrying
/// key material. Empty slots count neither way (1b scope:
/// counts are credential slots, unlike Go's row counts).
#[must_use]
pub fn vault_counts(raw: &JsonMap<String, JsonValue>) -> (usize, usize) {
    let mut sealed = 0;
    let mut plaintext = 0;
    // Both-shape slots count both ways (truthful counts).
    if sealed_pair(raw, KILO_WRAPPED_DEK, KILO_CIPHERTEXT).is_some() {
        sealed += 1;
    }
    if plaintext_slot(raw, "kiloApiKey").is_some() {
        plaintext += 1;
    }
    if let Some(upstreams) = raw.get("localUpstreams").and_then(JsonValue::as_array) {
        for upstream in upstreams.iter().filter_map(JsonValue::as_object) {
            if sealed_pair(upstream, "apiKeyWrappedDek", "apiKeyCiphertext").is_some() {
                sealed += 1;
            }
            if plaintext_slot(upstream, "apiKey").is_some() {
                plaintext += 1;
            }
        }
    }
    (sealed, plaintext)
}

/// One credential slot through the vault write rules.
/// Existing sealed material that cannot open with the
/// current+previous master refuses ANY change (new
/// plaintext, planted/changed pair, deletion handled by the
/// caller); blank and byte-identical pair / identical
/// plaintext preserve it byte-identical. An incoming sealed
/// pair is only ever accepted byte-identical to the stored
/// pair — sealed material is never planted through a write.
/// Field names + label identifying one credential slot.
struct SlotSpec<'a> {
    plain_key: &'a str,
    wrapped_key: &'a str,
    ciphertext_key: &'a str,
    label: &'a str,
}

fn seal_slot(
    raw: &mut JsonMap<String, JsonValue>,
    existing: Option<&JsonMap<String, JsonValue>>,
    spec: &SlotSpec<'_>,
    vault: &Vault,
    allow_rewrap: bool,
) -> Result<usize, String> {
    let SlotSpec {
        plain_key,
        wrapped_key,
        ciphertext_key,
        label,
    } = *spec;
    let existing_pair = existing.and_then(|map| sealed_pair(map, wrapped_key, ciphertext_key));
    let existing_plain = existing.and_then(|map| plaintext_slot(map, plain_key));
    let incoming_pair = sealed_pair(raw, wrapped_key, ciphertext_key);
    let incoming_plain = plaintext_slot(raw, plain_key).map(str::to_string);
    // Planted/changed sealed material: any non-blank pair
    // field that is not byte-identical to the stored pair.
    let pair_field =
        |map: Option<&JsonMap<String, JsonValue>>, key: &str| map.and_then(|m| m.get(key)).cloned();
    let planted = [wrapped_key, ciphertext_key].iter().any(|key| {
        match raw.get(*key) {
            None => false,
            Some(JsonValue::String(value)) if value.trim().is_empty() => false,
            // Rotate re-wraps the DEK only: ciphertext must
            // stay byte-identical, wrapped may change.
            Some(_) if allow_rewrap && *key == wrapped_key => {
                raw.get(ciphertext_key).cloned() != pair_field(existing, ciphertext_key)
            }
            Some(value) => Some(value.clone()) != pair_field(existing, key),
        }
    });
    if planted {
        return Err(format!(
            "vault: {label} sealed material cannot be planted or changed through a settings write; refusing (stored sealed material preserved)"
        ));
    }
    if let Some(plain) = incoming_plain {
        let trimmed = plain.trim();
        if let Some((wrapped, ciphertext)) = existing_pair {
            match vault.open(wrapped, ciphertext) {
                Ok(opened) if opened == trimmed => {
                    // Identical plaintext: preserve pair bytes.
                    raw.remove(plain_key);
                    raw.insert(wrapped_key.into(), JsonValue::String(wrapped.into()));
                    raw.insert(ciphertext_key.into(), JsonValue::String(ciphertext.into()));
                    return Ok(0);
                }
                Ok(_) => {
                    if !vault.enabled() {
                        return Err(format!(
                            "vault: {label} is sealed; refusing to change it without a working ROUTER_MASTER_KEY (previous-only/absent master can open but not seal)"
                        ));
                    }
                    // Openable + working master: reseal below.
                }
                Err(_) => {
                    if existing_plain == Some(plain.as_str()) && incoming_pair.is_some() {
                        // Both-shape slot, unchanged: preserve.
                        return Ok(0);
                    }
                    return Err(format!(
                        "vault: {label} is sealed but cannot open with the current or previous ROUTER_MASTER_KEY; refusing any change to sealed material (blank or identical writes preserve it)"
                    ));
                }
            }
        }
        let unchanged = existing_plain == Some(plain.as_str());
        if vault.enabled() {
            let (wrapped, ciphertext) = vault
                .seal(trimmed)
                .map_err(|e| format!("vault: seal {label}: {e}"))?;
            raw.remove(plain_key);
            raw.insert(wrapped_key.into(), JsonValue::String(wrapped));
            raw.insert(ciphertext_key.into(), JsonValue::String(ciphertext));
            return Ok(1);
        }
        if vault.malformed.is_some() && !unchanged {
            return Err(format!(
                "vault: {} is malformed; refusing to store {label} in plaintext",
                vault.malformed.as_deref().unwrap_or_default()
            ));
        }
        // Absent/previous-only master, no sealed pair:
        // plaintext stays (opt-in), unchanged or new.
        return Ok(0);
    }
    // Blank/absent plaintext.
    if incoming_pair.is_some() {
        // Byte-identical pair (planted check passed): keep.
        raw.remove(plain_key);
        return Ok(0);
    }
    // Preserve the stored slot byte-identical (sealed,
    // plaintext, or both-shape).
    raw.remove(plain_key);
    raw.remove(wrapped_key);
    raw.remove(ciphertext_key);
    if let Some(existing) = existing {
        for key in [wrapped_key, ciphertext_key, plain_key] {
            if let Some(value) = existing.get(key) {
                raw.insert(key.into(), value.clone());
            }
        }
    }
    Ok(0)
}

/// Seal plaintext slots in a raw map before persist.
/// `existing` is the on-disk map. See `seal_slot` for the
/// per-slot rules; deleting a local upstream whose sealed
/// slot cannot open is likewise refused by name.
///
/// # Errors
/// Refuses, naming the slot: planted or changed sealed material; a change
/// to a sealed slot neither the current nor previous master can open;
/// changing a sealed value without a working current master; storing new
/// plaintext under a malformed master configuration; deleting or renaming
/// a local upstream whose sealed key cannot open; or a failed seal
/// (`/dev/urandom` read or AES-GCM encryption).
pub fn seal_raw_secrets(
    raw: &mut JsonMap<String, JsonValue>,
    existing: &JsonMap<String, JsonValue>,
    vault: &Vault,
) -> Result<usize, String> {
    seal_raw_secrets_inner(raw, existing, vault, false)
}

/// Rotate-only variant: a re-wrapped DEK (ciphertext
/// byte-identical) is not a planted pair.
///
/// # Errors
/// The same refusals as [`seal_raw_secrets`], except a wrapped DEK may
/// differ from the stored one when its ciphertext is byte-identical
/// (rotation re-wrap); a changed ciphertext is still refused as planted
/// sealed material, and an unopenable sealed slot still blocks changes
/// and upstream deletion.
pub fn seal_raw_secrets_rewrapped(
    raw: &mut JsonMap<String, JsonValue>,
    existing: &JsonMap<String, JsonValue>,
    vault: &Vault,
) -> Result<usize, String> {
    seal_raw_secrets_inner(raw, existing, vault, true)
}

fn seal_raw_secrets_inner(
    raw: &mut JsonMap<String, JsonValue>,
    existing: &JsonMap<String, JsonValue>,
    vault: &Vault,
    allow_rewrap: bool,
) -> Result<usize, String> {
    let mut sealed_now = seal_slot(
        raw,
        Some(existing),
        &SlotSpec {
            plain_key: "kiloApiKey",
            wrapped_key: KILO_WRAPPED_DEK,
            ciphertext_key: KILO_CIPHERTEXT,
            label: "kiloApiKey",
        },
        vault,
        allow_rewrap,
    )?;
    let existing_upstreams: Vec<JsonMap<String, JsonValue>> = existing
        .get("localUpstreams")
        .and_then(JsonValue::as_array)
        .map_or_else(Vec::new, |rows| {
            rows.iter()
                .filter_map(JsonValue::as_object)
                .cloned()
                .collect()
        });
    // Absent localUpstreams preserves the stored rows
    // (blank-preserve analogue for unrelated writes).
    if !raw.contains_key("localUpstreams") && existing.contains_key("localUpstreams") {
        raw.insert("localUpstreams".into(), existing["localUpstreams"].clone());
    }
    if let Some(upstreams) = raw
        .get_mut("localUpstreams")
        .and_then(JsonValue::as_array_mut)
    {
        let mut seen: Vec<String> = Vec::new();
        for upstream in upstreams.iter_mut().filter_map(JsonValue::as_object_mut) {
            let name = upstream
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            seen.push(name.clone());
            let prior = existing_upstreams
                .iter()
                .find(|row| row.get("name").and_then(JsonValue::as_str) == Some(name.as_str()));
            sealed_now += seal_slot(
                upstream,
                prior,
                &SlotSpec {
                    plain_key: "apiKey",
                    wrapped_key: "apiKeyWrappedDek",
                    ciphertext_key: "apiKeyCiphertext",
                    label: &format!("localUpstreams[{name}] apiKey"),
                },
                vault,
                allow_rewrap,
            )?;
        }
        // Deleting/renaming an upstream whose sealed slot
        // cannot open destroys sealed material: refuse.
        for prior in &existing_upstreams {
            let name = prior
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            if seen.iter().any(|seen_name| seen_name == name) {
                continue;
            }
            if let Some((wrapped, ciphertext)) =
                sealed_pair(prior, "apiKeyWrappedDek", "apiKeyCiphertext")
                && vault.open(wrapped, ciphertext).is_err()
            {
                return Err(format!(
                    "vault: localUpstreams[{name}] apiKey is sealed but cannot open with the current or previous ROUTER_MASTER_KEY; refusing to delete sealed material"
                ));
            }
        }
    }
    Ok(sealed_now)
}

/// Re-wrap every sealed DEK in a raw map under a new master
/// key (Go `RewrapConnectionDEKs`): failures are named and
/// left byte-identical, ciphertext never touched.
pub fn rewrap_raw_secrets(
    raw: &mut JsonMap<String, JsonValue>,
    vault: &Vault,
    new_master_key: &[u8; crate::vault::KEY_SIZE],
) -> (usize, Vec<String>) {
    let mut rewrapped = 0;
    let mut failures = Vec::new();
    if let Some(wrapped) = raw
        .get(KILO_WRAPPED_DEK)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        && !wrapped.is_empty()
    {
        match vault.rewrap(&wrapped, new_master_key) {
            Ok(next) => {
                raw.insert(KILO_WRAPPED_DEK.into(), JsonValue::String(next));
                rewrapped += 1;
            }
            Err(_) => failures.push("kiloApiKey".to_string()),
        }
    }
    if let Some(upstreams) = raw
        .get_mut("localUpstreams")
        .and_then(JsonValue::as_array_mut)
    {
        for upstream in upstreams.iter_mut().filter_map(JsonValue::as_object_mut) {
            let name = upstream
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            let Some(wrapped) = upstream
                .get("apiKeyWrappedDek")
                .and_then(JsonValue::as_str)
                .map(str::to_string)
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            match vault.rewrap(&wrapped, new_master_key) {
                Ok(next) => {
                    upstream.insert("apiKeyWrappedDek".into(), JsonValue::String(next));
                    rewrapped += 1;
                }
                Err(_) => failures.push(format!("localUpstreams[{name}]")),
            }
        }
    }
    (rewrapped, failures)
}

/// Doctor line for the vault (counts + state, never material).
#[must_use]
pub fn vault_doctor_line(state: &VaultState) -> String {
    if let Some(name) = &state.malformed {
        return format!(
            "vault:    ERROR {name} is malformed (want base64 32-byte); sealing refused, sealed {} plaintext {}",
            state.sealed, state.plaintext
        );
    }
    if state.previous_only {
        let mut line = format!(
            "vault:    enabled for opening via ROUTER_MASTER_KEY_PREVIOUS only (sealing refused until ROUTER_MASTER_KEY is set), sealed {} plaintext {}",
            state.sealed, state.plaintext
        );
        if !state.errors.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(line, ", {} slot(s) cannot open", state.errors.len());
        }
        return line;
    }
    if state.enabled {
        let mut line = format!(
            "vault:    enabled (AES-256-GCM envelope), sealed {} plaintext {}",
            state.sealed, state.plaintext
        );
        if state.migrated > 0 {
            use std::fmt::Write as _;
            let _ = write!(line, ", migrated {} this boot", state.migrated);
        }
        if !state.errors.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(line, ", {} slot(s) cannot open", state.errors.len());
        }
        return line;
    }
    if state.sealed > 0 {
        return format!(
            "vault:    ERROR {} sealed slot(s) present but ROUTER_MASTER_KEY absent; sealed material preserved, affected keys unavailable",
            state.sealed
        );
    }
    if state.plaintext > 0 {
        return format!(
            "vault:    disabled (no ROUTER_MASTER_KEY); {} credential slot(s) in plaintext — set ROUTER_MASTER_KEY (base64 32-byte) to seal",
            state.plaintext
        );
    }
    "vault:    disabled (no ROUTER_MASTER_KEY); no credential slots".to_string()
}

fn open_sealed_slots(
    raw: &JsonMap<String, JsonValue>,
    stored: &mut StoredConfig,
    vault: &Vault,
    state: &mut VaultState,
) {
    // Open sealed slots into typed fields.
    if let Some((wrapped, ciphertext)) = sealed_pair(raw, KILO_WRAPPED_DEK, KILO_CIPHERTEXT) {
        // Both-shape: the plaintext sibling is the live
        // credential (migration seals it); sealed bytes are
        // still preserved/refused per seal_slot rules.
        let has_plain = plaintext_slot(raw, "kiloApiKey").is_some();
        if let Ok(plain) = vault.open(wrapped, ciphertext) {
            if !has_plain {
                stored.kilo_api_key = plain;
            }
        } else {
            if !has_plain {
                stored.kilo_api_key.clear();
            }
            state.errors.push(
            "vault: kiloApiKey is sealed but cannot open (wrong or absent ROUTER_MASTER_KEY); Kilo key unavailable, sealed material preserved"
                .into(),
        );
        }
    }
    if let Some(upstreams) = raw.get("localUpstreams").and_then(JsonValue::as_array) {
        for (index, upstream) in upstreams.iter().enumerate() {
            let Some(upstream) = upstream.as_object() else {
                continue;
            };
            let Some((wrapped, ciphertext)) =
                sealed_pair(upstream, "apiKeyWrappedDek", "apiKeyCiphertext")
            else {
                continue;
            };
            let name = upstream
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            let has_plain = plaintext_slot(upstream, "apiKey").is_some();
            if let Ok(plain) = vault.open(wrapped, ciphertext) {
                if !has_plain && let Some(slot) = stored.local_upstreams.get_mut(index) {
                    slot.api_key = plain;
                }
            } else {
                if !has_plain && let Some(slot) = stored.local_upstreams.get_mut(index) {
                    slot.api_key.clear();
                }
                state.errors.push(format!(
                "vault: localUpstreams[{name}] apiKey is sealed but cannot open (wrong or absent ROUTER_MASTER_KEY); upstream key unavailable, sealed material preserved"
            ));
            }
        }
    }
}

fn migrate_plaintext(
    file: &Path,
    raw: &mut JsonMap<String, JsonValue>,
    stored: &mut StoredConfig,
    vault: &Vault,
    state: &mut VaultState,
    logs: &mut Vec<String>,
) {
    // Migrate plaintext -> sealed, persisted, when enabled.
    let (_, plaintext_before) = vault_counts(raw);
    if vault.enabled() && plaintext_before > 0 {
        let existing = raw.clone();
        match seal_raw_secrets(raw, &existing, vault) {
            Ok(migrated) if migrated > 0 || *raw != existing => {
                let body = format!(
                    "{}\n",
                    serde_json::to_string_pretty(&JsonValue::Object(raw.clone()))
                        .unwrap_or_else(|_| "{}".into())
                );
                // Atomic migration: tmp (0600) + rename, so a
                // crash cannot truncate the only config copy.
                let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
                let persisted = write_file_0600(&tmp.to_string_lossy(), body.as_bytes())
                    .and_then(|()| std::fs::rename(&tmp, file));
                if persisted.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                if persisted.is_ok() {
                    state.migrated = migrated;
                    logs.push(format!(
                    "vault: sealed {migrated} plaintext credential slot(s) (AES-256-GCM envelope)"
                ));
                    // Refresh raw members so views/persist see
                    // the sealed shape, keeping typed secrets.
                    let (reloaded, _) = load_from_bytes(Some(body.as_bytes()));
                    stored.raw = reloaded.raw;
                } else {
                    state.errors.push(
                        "vault: could not persist sealed config; plaintext left in place".into(),
                    );
                }
            }
            Ok(_) => {}
            Err(message) => state.errors.push(message),
        }
    }
}

/// Boot resolution: open sealed slots into the typed config,
/// migrate plaintext slots to sealed (persisted) when the
/// vault is enabled, and record counts/named errors.
/// Sealed material is never overwritten on failure; a slot
/// that cannot open leaves its typed key empty with a named
/// error (Kilo then fails paid models by name, free lane
/// unaffected). Returns log lines (counts/names only).
pub fn apply_vault(data_dir: &Path, stored: &mut StoredConfig, vault: &Vault) -> Vec<String> {
    let mut logs = Vec::new();
    let mut state = VaultState {
        enabled: vault.enabled(),
        previous_only: vault.previous_only(),
        malformed: vault.malformed.clone(),
        ..VaultState::default()
    };
    let file = config_file(data_dir);
    let Ok(content) = std::fs::read(&file) else {
        stored.vault = state;
        return logs;
    };
    let Ok(JsonValue::Object(mut raw)) = serde_json::from_slice::<JsonValue>(&content) else {
        stored.vault = state;
        return logs;
    };
    open_sealed_slots(&raw, stored, vault, &mut state);
    migrate_plaintext(&file, &mut raw, stored, vault, &mut state, &mut logs);
    let (sealed, plaintext) = vault_counts(&raw);
    state.sealed = sealed;
    state.plaintext = plaintext;
    if let Some(name) = &state.malformed {
        logs.push(format!(
            "vault: ERROR {name} is malformed (want base64 32-byte); sealing refused"
        ));
    } else if !state.enabled && plaintext > 0 {
        logs.push(format!(
            "vault: no master key configured; {plaintext} credential slot(s) stay in plaintext (set ROUTER_MASTER_KEY to seal)"
        ));
    }
    logs.extend(state.errors.iter().cloned());
    stored.vault = state;
    logs
}
