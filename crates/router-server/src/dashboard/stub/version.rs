use crate::dashboard::api::format_rfc3339;
use serde_json::{Value, json};

// ---------- version ----------

/// `GET /api/version/check`: honest no-self-update shape.
/// `latest`/`download_url`/`note` come from the edge's
/// allowlisted GitHub check; failure leaves latest ==
/// current, `hasUpdate: false`, and a note.
#[must_use]
pub fn version_check_view(
    current: &str,
    latest: Option<&str>,
    download_url: &str,
    note: &str,
    os: &str,
    arch: &str,
    now_ms: i64,
) -> Value {
    let latest = latest.unwrap_or(current);
    let has_update = version_is_newer(latest, current);
    let mut view = json!({
        "currentVersion": current,
        "latestVersion": latest,
        "hasUpdate": has_update,
        "downloadUrl": if has_update { download_url } else { "" },
        "releaseNotes": "",
        "goVersion": "",
        "os": match os {
            "macos" => "darwin",
            other => other,
        },
        "arch": match arch {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        },
        "checkedAt": format_rfc3339(now_ms),
    });
    if !note.is_empty() {
        view["note"] = json!(note);
    }
    view
}

/// Semver-ish `latest > current` (numeric dotted parts,
/// leading `v` ignored; unparseable is never newer).
#[must_use]
pub fn version_is_newer(latest: &str, current: &str) -> bool {
    let parse = |text: &str| -> Option<Vec<u64>> {
        text.trim()
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()?
            .split('.')
            .map(|part| part.parse::<u64>().ok())
            .collect()
    };
    match (parse(latest), parse(current)) {
        (Some(mut latest), Some(mut current)) => {
            let len = latest.len().max(current.len());
            latest.resize(len, 0);
            current.resize(len, 0);
            latest > current
        }
        _ => false,
    }
}
