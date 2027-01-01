//! Changelog, database, currency and logo routes.

use crate::{
    AppState, CallerHeaders, HttpRequest, Json, Response, State, Uri, Value, auth,
    auth_json_response, dashboard, envelope_error_response, fresh_raw, has_valid_session,
    header_str, json, now_ms, persist_raw, reply_response, run_write, run_write_no_state, web,
};

pub(crate) async fn api_changelog() -> Response {
    reply_response(
        200,
        Some("text/markdown; charset=utf-8"),
        include_str!("../../../../CHANGELOG.md").as_bytes().to_vec(),
    )
}

pub(crate) fn dir_size_bytes(path: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                dir_size_bytes(&path)
            } else {
                entry.metadata().map_or(0, |meta| meta.len())
            }
        })
        .sum()
}

pub(crate) fn database_sizes(state: &AppState) -> (u64, usize, Option<i64>, Option<i64>, u64) {
    let config = std::fs::metadata(&state.config_file).map_or(0, |meta| meta.len());
    let activity = dir_size_bytes(&state.data_dir.join("activity"));
    let (count, oldest, newest, reclaimable) =
        state.activity.lock().map_or((0, None, None, 0), |store| {
            let (count, oldest, newest) = store.inventory();
            let report = store.db_report();
            (count, oldest, newest, report.reclaimable_bytes)
        });
    (config + activity, count, oldest, newest, reclaimable)
}

pub(crate) async fn api_database_stats(State(state): State) -> Json<Value> {
    let (size, count, oldest, newest, reclaimable) = database_sizes(&state);
    let mut view = json!({
        "databaseSizeBytes": size,
        "reclaimableBytes": reclaimable,
        "requestDetailsCount": count,
        "usageHistoryCount": count,
    });
    if let Some(stamp) = oldest {
        view["usageHistoryOldestTimestamp"] = json!(crate::dashboard::api::format_rfc3339(stamp));
    }
    if let Some(stamp) = newest {
        view["usageHistoryNewestTimestamp"] = json!(crate::dashboard::api::format_rfc3339(stamp));
    }
    if let Ok(store) = state.activity.lock() {
        view["requestDetailsCount"] = json!(store.db_report().detail_rows);
        let status = dashboard::usage::observability_status_view(&store.db_report());
        if let (Some(view), Some(status)) = (view.as_object_mut(), status.as_object()) {
            for (key, value) in status {
                view.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    Json(view)
}

pub(crate) async fn api_database_prune(State(state): State, uri: Uri) -> Response {
    // Manual detail prune: enforces the persisted
    // retention settings as normalized (`retentionDays`
    // / `maxStorageMb` `0` = that bound off;
    // `maxRequestRecords` always 1..=1000) over
    // `requestDetails` only — the usage
    // ledger has its own prune-usage endpoint and is
    // never touched here.
    let dry_run = matches!(
        dashboard::query_get(uri.query(), "dryRun").as_str(),
        "1" | "true" | "yes"
    );
    let outcome = state.activity.lock().map_or_else(
        |_| Err("activity store unavailable; prune aborted".to_string()),
        |mut store| store.prune_details(now_ms(), dry_run),
    );
    let report = outcome.clone().unwrap_or_default();
    let (size, _count, _oldest, _newest, reclaimable) = database_sizes(&state);
    let mut view = json!({
        "success": outcome.is_ok(),
        "pruned": report.pruned,
        "byAge": report.by_age,
        "byCount": report.by_count,
        "bySize": report.by_size,
        "overStorageCap": report.over_storage_cap,
        "databaseSizeBytes": size,
        "reclaimableBytes": reclaimable,
    });
    if let Err(error) = &outcome {
        view["error"] = json!(error);
    }
    if dry_run {
        view["dryRun"] = json!(true);
        view["wouldDelete"] = json!(report.pruned);
    }
    Json(view).into_response()
}

pub(crate) async fn api_request_details_clear(State(state): State) -> Response {
    let outcome = state.activity.lock().map_or_else(
        |_| Err("activity store unavailable; clear aborted".to_string()),
        |mut store| store.clear_details(),
    );
    let mut view = json!({ "success": outcome.is_ok(), "cleared": outcome.clone().unwrap_or(0) });
    if let Err(error) = &outcome {
        view["error"] = json!(error);
    }
    Json(view).into_response()
}

fn prune_usage_invalid(message: &str) -> Response {
    run_write_no_state(&crate::dashboard::writes::flat_error(
        400,
        message,
        "invalid_request",
    ))
}

fn prune_usage_days(parsed: &Value, days_query: &str) -> Result<Option<i64>, Box<Response>> {
    let days = if days_query.is_empty() {
        parsed.get("days").and_then(Value::as_i64)
    } else {
        match days_query.parse::<i64>() {
            Ok(days) if days > 0 => Some(days),
            _ => {
                return Err(Box::new(prune_usage_invalid(
                    "days must be a positive integer",
                )));
            }
        }
    };
    if let Some(days) = days
        && days > 36_525
    {
        return Err(Box::new(prune_usage_invalid(
            "days exceeds the 100-year ceiling",
        )));
    }
    Ok(days)
}

fn prune_usage_cutoff(
    state: &AppState,
    before: &str,
    days: Option<i64>,
    now: i64,
) -> Result<i64, Box<Response>> {
    if !before.is_empty() {
        let parsed_before = crate::dashboard::api::parse_rfc3339_ms(before)
            .or_else(|| crate::dashboard::api::parse_rfc3339_ms(&format!("{before}T00:00:00Z")));
        return match parsed_before {
            Some(stamp) if stamp < now => Ok(stamp),
            Some(_) => Err(Box::new(prune_usage_invalid(
                "before must be an instant in the past",
            ))),
            None => Err(Box::new(prune_usage_invalid(
                "before must be an RFC3339 timestamp or YYYY-MM-DD date",
            ))),
        };
    }
    if let Some(days) = days.filter(|days| *days > 0) {
        return Ok(now - days * 86_400_000);
    }
    let setting = fresh_raw(state)
        .get("usageHistoryRetentionDays")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if setting <= 0 {
        return Err(Box::new(prune_usage_invalid(
            "give?days (or {\"days\":N}) greater than zero: to keep the ledger forever, set retention to Off instead of pruning",
        )));
    }
    Ok(now - setting * 86_400_000)
}

fn prune_usage_response(
    outcome: &Result<(usize, i64), String>,
    pruned: usize,
    carried: i64,
    cutoff_text: &str,
    dry_run: bool,
    size: u64,
    reclaimable: u64,
) -> Response {
    if dry_run {
        Json(json!({
            "success": outcome.is_ok(),
            "dryRun": true,
            "wouldDelete": pruned,
            "cutoff": cutoff_text,
            "databaseSizeBytes": size,
            "reclaimableBytes": reclaimable,
        }))
        .into_response()
    } else {
        let mut view = json!({
            "success": outcome.is_ok(),
            "dryRun": false,
            "pruned": pruned,
            "carriedTokens": carried,
            "cutoff": cutoff_text,
            "databaseSizeBytes": size,
            "reclaimableBytes": reclaimable,
        });
        if let Err(error) = outcome {
            view["error"] = json!(error);
        }
        Json(view).into_response()
    }
}

pub(crate) async fn api_database_prune_usage(
    State(state): State,
    uri: Uri,
    body: String,
) -> Response {
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let dry_run = matches!(
        dashboard::query_get(uri.query(), "dryRun").as_str(),
        "1" | "true" | "yes"
    );
    let days_query = dashboard::query_get(uri.query(), "days");
    let before_query = dashboard::query_get(uri.query(), "before");
    let days = match prune_usage_days(&parsed, &days_query) {
        Ok(days) => days,
        Err(response) => return *response,
    };
    let before = if before_query.is_empty() {
        parsed
            .get("before")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        before_query
    };
    let now = now_ms();
    let cutoff = match prune_usage_cutoff(&state, &before, days, now) {
        Ok(cutoff) => cutoff,
        Err(response) => return *response,
    };
    let outcome = state
        .activity
        .lock()
        .map_or(Ok((0, 0)), |mut store| store.prune_before(cutoff, dry_run));
    let (pruned, carried) = outcome.clone().unwrap_or((0, 0));
    let cutoff_text = crate::dashboard::api::format_rfc3339(cutoff);
    let (size, _count, _oldest, _newest, reclaimable) = database_sizes(&state);
    prune_usage_response(
        &outcome,
        pruned,
        carried,
        &cutoff_text,
        dry_run,
        size,
        reclaimable,
    )
}

pub(crate) async fn api_database_vacuum(State(state): State) -> Json<Value> {
    // A1: real VACUUM on the activity SQLite store (Go
    // database_maintenance.go parity), then fresh sizes.
    let vacuum_ok = state
        .activity
        .lock()
        .map_or(true, |mut store| store.vacuum_db().2);
    let (size, _count, _oldest, _newest, reclaimable) = database_sizes(&state);
    Json(json!({
        "success": vacuum_ok,
        "databaseSizeBytes": size,
        "reclaimableBytes": reclaimable,
    }))
}

/// `x-9r-password` re-verification for database
/// export/import when the caller has no session and a
/// password is set (Go export step-up; import too, a
/// stated hardening). `None` = authorized.
pub(crate) async fn database_password_check(
    req: &HttpRequest,
    state: &AppState,
) -> Option<Response> {
    if has_valid_session(state, req) {
        return None;
    }
    let stored_hash = state.auth.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .and_then(|store| store.password_hash().ok().flatten())
    })?;
    let presented = header_str(req, "x-9r-password").unwrap_or("").to_string();
    let Ok(_permit) = state.verify_semaphore.clone().try_acquire_owned() else {
        return Some(auth_json_response(
            429,
            &json!({"error": {"message": "too many authentication attempts", "type": "rate_limit_error", "code": "rate_limit_exceeded"}, "retryAfter": 1}),
            None,
            Some(1),
        ));
    };
    let verified = tokio::task::spawn_blocking(move || {
        !presented.is_empty()
            && presented.len() <= auth::MAX_PASSWORD_LEN
            && auth::verify_password(&presented, &stored_hash)
    })
    .await
    .unwrap_or(false);
    if verified {
        None
    } else {
        Some(envelope_error_response(
            401,
            "Unauthorized: dashboard password required",
        ))
    }
}

pub(crate) async fn api_database_export(req: HttpRequest, State(state): State) -> Response {
    if let Some(response) = database_password_check(&req, &state).await {
        return response;
    }
    let mut exported = crate::dashboard::stub::database_export(&fresh_raw(&state));
    if let Ok(guard) = state.providers.lock()
        && let Some(store) = guard.as_ref()
    {
        let (nodes, connections) = store.export_sections();
        exported["providerNodes"] = nodes;
        exported["providerConnections"] = connections;
    }
    let date = crate::dashboard::api::format_rfc3339(now_ms());
    let filename = format!("9router-backup-{}.json", &date[..10.min(date.len())]);
    let mut response = reply_response(
        200,
        Some("application/json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&exported).unwrap_or_else(|_| "{}".to_string())
        )
        .into_bytes(),
    );
    if let Ok(value) = actix_web::http::header::HeaderValue::from_str(&format!(
        "attachment; filename=\"{filename}\""
    )) {
        response
            .headers_mut()
            .insert(actix_web::http::header::CONTENT_DISPOSITION, value);
    }
    response
}

pub(crate) async fn api_database_import(
    req: HttpRequest,
    State(state): State,
    uri: Uri,
    body: web::Bytes,
) -> Response {
    if let Some(response) = database_password_check(&req, &state).await {
        return response;
    }
    let dry_run = matches!(
        dashboard::query_get(uri.query(), "dryRun").as_str(),
        "1" | "true" | "yes"
    );
    let text = String::from_utf8_lossy(&body);
    let outcome = crate::dashboard::stub::database_import(&fresh_raw(&state), &text, dry_run);
    if !dry_run
        && outcome.status < 400
        && let Ok(payload) = serde_json::from_str::<Value>(&text)
        && let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let auth_on =
            crate::auth_snapshot(&state).is_ok_and(crate::auth::Snapshot::gate_requires_session);
        let empty = json!([]);
        store.import_sections(
            payload.get("providerNodes").unwrap_or(&empty),
            payload.get("providerConnections").unwrap_or(&empty),
            auth_on,
            now_ms(),
        );
    }
    run_write(&state, &outcome)
}

pub(crate) async fn api_currency_refresh(State(state): State, body: String) -> Response {
    let (code, codes, show_both) = match crate::dashboard::stub::currency_refresh_validate(&body) {
        Ok(validated) => validated,
        Err(outcome) => return run_write_no_state(&outcome),
    };
    let client = match wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return run_write_no_state(&crate::dashboard::writes::flat_error(
                502,
                &format!("no rate provider answered ({err})"),
                "upstream_error",
            ));
        }
    };
    let mut attempts = Vec::new();
    for source in crate::dashboard::stub::CURRENCY_SOURCES {
        let fetched = async {
            let response = client
                .get(source)
                .header("user-agent", "9Router")
                .header("accept", "application/json")
                .send()
                .await
                .map_err(|err| err.to_string())?;
            if !response.status().is_success() {
                return Err(format!("HTTP {}", response.status().as_u16()));
            }
            let text = response.text().await.map_err(|err| err.to_string())?;
            if text.len() > 1024 * 1024 {
                return Err("response too large".to_string());
            }
            let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
            let rates = parsed
                .get("rates")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            Ok::<serde_json::Map<String, Value>, String>(rates)
        }
        .await;
        match fetched {
            Ok(rates) if codes.iter().any(|wanted| rates.contains_key(wanted)) => {
                return run_write(
                    &state,
                    &crate::dashboard::stub::currency_refresh_apply(
                        &fresh_raw(&state),
                        &code,
                        &codes,
                        show_both,
                        &rates,
                        source,
                        now_ms(),
                    ),
                );
            }
            Ok(_) => attempts.push(format!("{source}: no requested rates")),
            Err(err) => attempts.push(format!("{source}: {err}")),
        }
    }
    run_write_no_state(&crate::dashboard::writes::flat_error(
        502,
        &format!("no rate provider answered ({})", attempts.join("; ")),
        "upstream_error",
    ))
}

pub(crate) async fn api_logo_upload(
    State(state): State,
    headers: CallerHeaders,
    body: web::Bytes,
) -> Response {
    let content_type = headers
        .0
        .get(actix_web::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let upload = match crate::dashboard::stub::parse_logo_multipart(content_type, &body) {
        Ok(upload) => upload,
        Err(outcome) => return run_write_no_state(&outcome),
    };
    let uploads = state.data_dir.join("uploads");
    let target = uploads.join(format!("logo{}", upload.ext));
    let write = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&uploads)?;
        let tmp = uploads.join("logo.tmp");
        std::fs::write(&tmp, &upload.bytes)?;
        std::fs::rename(&tmp, &target)?;
        for (ext, _media) in crate::dashboard::stub::LOGO_EXTENSIONS {
            if ext != upload.ext {
                let _ = std::fs::remove_file(uploads.join(format!("logo{ext}")));
            }
        }
        Ok(())
    })();
    if let Err(err) = write {
        return run_write_no_state(&crate::dashboard::writes::error(500, &err.to_string()));
    }
    let app_logo_url = format!("/uploads/logo{}", upload.ext);
    let mut raw = fresh_raw(&state);
    raw.insert("appLogoUrl".to_string(), json!(app_logo_url));
    if let Err(response) = persist_raw(&state, &raw) {
        return *response;
    }
    Json(json!({
        "status": "ok",
        "appLogoUrl": app_logo_url,
        "mediaType": crate::dashboard::stub::logo_media_type(&upload.ext),
        "bytes": upload.bytes.len(),
    }))
    .into_response()
}

pub(crate) async fn api_logo_serve(State(state): State, path: web::Path<String>) -> Response {
    let name = crate::dashboard::stub::unescape_segment(&path.into_inner());
    let found = crate::dashboard::stub::LOGO_EXTENSIONS
        .iter()
        .find(|(ext, _media)| name == format!("logo{ext}"));
    let Some((ext, media)) = found else {
        return run_write_no_state(&crate::dashboard::writes::error(404, "not found"));
    };
    let Ok(bytes) = std::fs::read(state.data_dir.join("uploads").join(&name)) else {
        return run_write_no_state(&crate::dashboard::writes::error(404, "not found"));
    };
    let mut response = reply_response(200, Some(media), bytes);
    let headers = response.headers_mut();
    headers.insert(
        actix_web::http::header::CACHE_CONTROL,
        actix_web::http::header::HeaderValue::from_static("public, max-age=0, must-revalidate"),
    );
    headers.insert(
        actix_web::http::header::X_CONTENT_TYPE_OPTIONS,
        actix_web::http::header::HeaderValue::from_static("nosniff"),
    );
    if *ext == ".svg" {
        headers.insert(
            actix_web::http::header::CONTENT_SECURITY_POLICY,
            actix_web::http::header::HeaderValue::from_static(
                "default-src 'none'; style-src 'unsafe-inline'; sandbox",
            ),
        );
    }
    response
}
