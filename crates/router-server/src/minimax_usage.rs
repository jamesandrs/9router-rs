//! `MiniMax` Code quota usage: credits balance, plan tier,
//! and M Plan rate windows, ported from 9router-go
//! `usage_minimax_code*.go` (signed workspace+membership
//! merge, plain-Bearer `coding_plan/remains` windows).

use serde_json::{Value, json};

use crate::checkin::{
    MiniMaxSite, account_by_id, bounded_json, client, data_field, minimax_identity,
    minimax_refresh, minimax_signed_call, minimax_site,
};
use crate::providers::oauth::OAuthCredentials;
use crate::state::AppState;

/// Number-or-numeric-string field (mcode publishes both).
fn minimax_num(v: &Value) -> Option<f64> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn minimax_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Account plan + credits, Go `miniMaxCodePlan`.
#[derive(Default)]
struct MiniMaxPlan {
    has_token_plan: bool,
    has_plan_known: bool,
    op_group_id: String,
    tier: String,
    balance: Option<f64>,
    expires_at: f64,
}

impl MiniMaxPlan {
    fn merge(&mut self, src: Self) {
        if src.has_plan_known {
            self.has_token_plan = src.has_token_plan;
            self.has_plan_known = true;
        }
        if !src.op_group_id.is_empty() {
            self.op_group_id = src.op_group_id;
        }
        if !src.tier.is_empty() {
            self.tier = src.tier;
        }
        if src.balance.is_some() {
            self.balance = src.balance;
        }
        if src.expires_at > 0.0 {
            self.expires_at = src.expires_at;
        }
    }

    fn label(&self) -> String {
        if !self.has_token_plan {
            "Free".into()
        } else if self.tier.is_empty() {
            "M Plan".into()
        } else {
            format!("M Plan {}", self.tier)
        }
    }
}

/// Parse a membership answer or workspace entry (Go
/// `parseMiniMaxCodeMembership`): fields at top level or
/// under `data`, balance from `op_credit_summary` (string or
/// number) or bare `opcredit_balance`.
fn parse_minimax_membership(env: &Value) -> MiniMaxPlan {
    let pick = |key: &str| -> &Value {
        if env.get(key).is_some_and(|v| !v.is_null()) {
            &env[key]
        } else {
            &env["data"][key]
        }
    };
    let summary = if env["op_credit_summary"].is_object() {
        &env["op_credit_summary"]
    } else {
        &env["data"]["op_credit_summary"]
    };
    MiniMaxPlan {
        has_token_plan: pick("has_token_plan").as_bool().unwrap_or(false),
        has_plan_known: pick("has_token_plan").is_boolean(),
        op_group_id: minimax_str(pick("op_group_id")),
        tier: minimax_str(pick("token_plan_tier")),
        balance: minimax_num(&summary["total_remaining_amount"])
            .or_else(|| minimax_num(pick("opcredit_balance"))),
        expires_at: minimax_num(pick("token_plan_expires_at")).unwrap_or(0.0),
    }
}

fn minimax_epoch_ms(v: f64) -> i64 {
    // Epoch seconds or milliseconds, normalized to ms.
    let whole = format!("{v:.0}").parse::<i64>().unwrap_or(i64::MAX);
    if v < 1e12 {
        whole.saturating_mul(1000)
    } else {
        whole
    }
}

/// M Plan rate windows from `coding_plan/remains` (Go
/// `parseMiniMaxCodePlanWindows`): one interval + one weekly
/// percent row per model; fully-spent rows hidden, status 2
/// (exhausted, no percentage) shown as 0% left.
fn parse_minimax_plan_windows(body: &Value) -> Result<Vec<(String, Value)>, String> {
    let base_code = minimax_num(&body["base_resp"]["status_code"]).unwrap_or(0.0);
    if base_code != 0.0 {
        let msg = body["base_resp"]["status_msg"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("status {base_code}"), str::to_string);
        return Err(format!("MiniMax said {base_code:.0}: {msg}"));
    }
    let Some(rows) = body["model_remains"].as_array() else {
        return Err("no plan in the reply".into());
    };
    let mut out = Vec::new();
    for row in rows {
        let name = minimax_str(&row["model_name"]);
        let spent = minimax_num(&row["current_interval_status"]) == Some(3.0)
            && minimax_num(&row["current_weekly_status"]) == Some(3.0)
            && minimax_num(&row["current_interval_total_count"]) == Some(0.0)
            && minimax_num(&row["current_weekly_total_count"]) == Some(0.0);
        if name.is_empty() || spent {
            continue;
        }
        let general = name.eq_ignore_ascii_case("general");
        // (remaining %, status, start, end, weekly)
        let specs = [
            (
                &row["current_interval_remaining_percent"],
                minimax_num(&row["current_interval_status"]).unwrap_or(0.0),
                minimax_num(&row["start_time"]).unwrap_or(0.0),
                minimax_num(&row["end_time"]).unwrap_or(0.0),
                false,
            ),
            (
                &row["current_weekly_remaining_percent"],
                minimax_num(&row["current_weekly_status"]).unwrap_or(0.0),
                minimax_num(&row["weekly_start_time"]).unwrap_or(0.0),
                minimax_num(&row["weekly_end_time"]).unwrap_or(0.0),
                true,
            ),
        ];
        for (left_raw, status, start, end, weekly) in specs {
            // Status codes are small integers published as numbers.
            let exhausted = (status - 2.0).abs() < 0.5;
            if (status - 3.0).abs() < 0.5 || (left_raw.is_null() && !exhausted) {
                continue;
            }
            let left = if exhausted {
                0.0
            } else {
                minimax_num(left_raw).unwrap_or(0.0).clamp(0.0, 100.0)
            };
            let label = if weekly {
                "7 days".to_string()
            } else if start > 0.0 && end > start {
                let span_ms = minimax_epoch_ms(end) - minimax_epoch_ms(start);
                if span_ms > 0 && span_ms % 86_400_000 == 0 {
                    format!("{} days", span_ms / 86_400_000)
                } else if span_ms > 0 && span_ms % 3_600_000 == 0 {
                    format!("{} hours", span_ms / 3_600_000)
                } else if span_ms > 0 {
                    format!("{} minutes", span_ms / 60_000)
                } else {
                    "Allowance".to_string()
                }
            } else {
                "Allowance".to_string()
            };
            let window_name = if general {
                label
            } else {
                let mut chars = name.chars();
                let titled = chars.next().map_or_else(String::new, |c| {
                    c.to_uppercase().collect::<String>() + chars.as_str()
                });
                format!("{titled} · {label}")
            };
            let reset_at = if end > 0.0 {
                json!(crate::keys::rfc3339_utc(minimax_epoch_ms(end)))
            } else {
                Value::Null
            };
            out.push((
                window_name.clone(),
                json!({"name": window_name, "used": 100.0 - left, "total": 100,
                    "remaining": left, "remainingPercentage": left,
                    "resetAt": reset_at, "unlimited": false}),
            ));
        }
    }
    Ok(out)
}

async fn minimax_plan_windows(
    site: &MiniMaxSite,
    token: &str,
    group: &str,
) -> Result<Vec<(String, Value)>, String> {
    let mut req = client()
        .map_err(|e| format!("M Plan: {e}"))?
        .get(format!(
            "{}/v1/api/openplatform/coding_plan/remains",
            site.platform
        ))
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {}", token.trim()));
    if !group.is_empty() {
        req = req.header("x-group-id", group);
    }
    let resp = req.send().await.map_err(|e| format!("M Plan: {e}"))?;
    let (status, body) = bounded_json(resp)
        .await
        .map_err(|e| format!("M Plan: {e}"))?;
    if status != 200 {
        return Err(format!("M Plan: HTTP {status}"));
    }
    parse_minimax_plan_windows(&body)
}

/// Own workspace (type 0) plan + id, Go
/// `miniMaxCodeOwnWorkspace`. `Err` only on sign-in refusal;
/// any other failure means no workspace row, membership is
/// the next source.
async fn minimax_own_workspace(
    site: &MiniMaxSite,
    token: &str,
    user_id: &str,
) -> Result<Option<(Value, MiniMaxPlan)>, (u16, String)> {
    let env = match minimax_signed_call(
        site,
        "/matrix/api/v1/user/get_user_extra_info",
        token,
        user_id,
        Some(&json!({})),
        &[],
    )
    .await
    {
        Ok(env) => env,
        Err((status, msg)) if matches!(status, 401 | 403) => return Err((status, msg)),
        Err(_) => return Ok(None),
    };
    let list = env["workspaces"]
        .as_array()
        .or_else(|| env["data"]["workspaces"].as_array());
    let Some(list) = list else {
        return Ok(None);
    };
    for row in list {
        if minimax_num(&row["workspace_type"]) != Some(0.0) {
            continue;
        }
        let id = &row["workspace_id"];
        if id.is_null() || minimax_num(id).is_some_and(|n| n < 0.0) {
            continue;
        }
        return Ok(Some((id.clone(), parse_minimax_membership(row))));
    }
    Ok(None)
}

async fn minimax_read_plan(
    site: &MiniMaxSite,
    token: &str,
    user_id: &str,
) -> Result<MiniMaxPlan, (u16, String)> {
    let membership = |body: Value| async move {
        let env = minimax_signed_call(
            site,
            "/matrix/api/v1/commerce/get_membership_info",
            token,
            user_id,
            Some(&body),
            &[],
        )
        .await?;
        Ok::<MiniMaxPlan, (u16, String)>(parse_minimax_membership(&env))
    };
    match minimax_own_workspace(site, token, user_id).await? {
        None => membership(json!({})).await,
        Some((workspace_id, mut plan)) => {
            // Membership only enriches the workspace row; its
            // failure must not erase what we have.
            if let Ok(extra) = membership(json!({"workspace_id": workspace_id})).await {
                plan.merge(extra);
            }
            Ok(plan)
        }
    }
}

async fn minimax_usage_once(
    creds: &OAuthCredentials,
    site: &MiniMaxSite,
    token: &str,
    user_id: &str,
) -> Result<Value, (u16, String)> {
    let user_id = if user_id.is_empty() {
        minimax_identity(site, token).await?
    } else {
        user_id.to_string()
    };
    let plan = minimax_read_plan(site, token, &user_id).await?;
    // Quotas is a name-keyed map: the dashboard parser
    // (`parse.ts` minimax case) iterates entries, so the
    // old array shape rendered rows named "0".
    let mut quotas = serde_json::Map::new();
    if let Some(balance) = plan.balance {
        quotas.insert(
            "Credits".into(),
            json!({"name": "Credits", "used": 0, "total": balance,
                "remaining": balance, "remainingPercentage": if balance > 0.0 { 100.0 } else { 0.0 },
                "resetAt": null, "unlimited": false,
                "isCreditBalance": true, "currency": "credits"}),
        );
    }
    if plan.has_token_plan && !plan.op_group_id.is_empty() {
        match minimax_plan_windows(site, token, &plan.op_group_id).await {
            Ok(windows) => {
                for (name, row) in windows {
                    quotas.insert(name, row);
                }
            }
            Err(message) => {
                // Additive: losing windows must not lose credits.
                quotas.insert(
                    "M Plan windows".into(),
                    json!({"name": "M Plan windows", "used": 0, "total": 0,
                        "resetAt": null, "message": message}),
                );
            }
        }
    }
    if quotas.is_empty() {
        quotas.insert(
            "Plan".into(),
            json!({"name": "Plan", "used": 0, "total": 0, "resetAt": null,
            "message": if plan.has_token_plan {
                "No usage data returned"
            } else {
                "Free account (no M Plan)"
            }}),
        );
    }
    let mut view = json!({"provider": creds.provider, "connectionId": creds.id,
        "plan": plan.label(), "quotas": quotas});
    if plan.expires_at > 0.0 {
        view["planExpiresAt"] = json!(crate::keys::rfc3339_utc(minimax_epoch_ms(plan.expires_at)));
    }
    Ok(view)
}

/// `MiniMax` usage: credits balance, plan tier, and M Plan
/// rate windows (Go `fetchMiniMaxCodeUsage`). A refused
/// sign-in force-refreshes and retries once.
pub(crate) async fn minimax_usage_for(state: &AppState, id: &str) -> Result<Value, String> {
    let creds = account_by_id(state, id).ok_or("connection not found")?;
    let site = minimax_site(&creds.provider).ok_or("unknown MiniMax Code site")?;
    let mut token = creds.access.clone();
    let user_id = data_field(&creds.data, &["realUserID", "real_user_id"]);
    for attempt in 0..2 {
        match minimax_usage_once(&creds, &site, &token, &user_id).await {
            Ok(view) => return Ok(view),
            Err((status, _)) if matches!(status, 401 | 403) && attempt == 0 => {
                token = minimax_refresh(state, &creds).await?;
            }
            Err((_, message)) => return Err(message),
        }
    }
    Err("MiniMax usage failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimax_usage_parse() {
        // String balance under data + top-level plan fields:
        // the old f64-only read rendered this as 0 credits.
        let plan = parse_minimax_membership(&json!({
            "has_token_plan": true, "token_plan_tier": "Pro",
            "op_group_id": 42,
            "data": {"op_credit_summary": {"total_remaining_amount": "1234.5"}}}));
        assert_eq!(plan.balance, Some(1234.5));
        assert_eq!(plan.op_group_id, "42");
        assert_eq!(plan.label(), "M Plan Pro");
        let bare = parse_minimax_membership(&json!({"data": {"opcredit_balance": "77"}}));
        assert_eq!(bare.balance, Some(77.0));
        assert_eq!(bare.label(), "Free");

        let windows = parse_minimax_plan_windows(&json!({
            "base_resp": {"status_code": 0},
            "model_remains": [
                {"model_name": "MiniMax-M3",
                 "current_interval_remaining_percent": 80,
                 "current_interval_status": 1,
                 "start_time": 1_767_322_445_i64, "end_time": 1_767_326_045_i64,
                 "current_weekly_remaining_percent": 0,
                 "current_weekly_status": 2,
                 "weekly_start_time": 1_767_322_445_i64,
                 "weekly_end_time": 1_767_927_245_i64},
                {"model_name": "MiniMax-M2.7",
                 "current_interval_status": 3, "current_weekly_status": 3,
                 "current_interval_total_count": 0,
                 "current_weekly_total_count": 0}]}))
        .expect("windows");
        assert_eq!(windows.len(), 2, "spent row hidden: {windows:?}");
        assert_eq!(windows[0].0, "MiniMax-M3 · 1 hours");
        assert_eq!(windows[0].1["remainingPercentage"], json!(80.0));
        assert_eq!(windows[0].1["used"], json!(20.0));
        assert_eq!(windows[1].0, "MiniMax-M3 · 7 days");
        assert_eq!(windows[1].1["remainingPercentage"], json!(0.0));
        assert!(parse_minimax_plan_windows(&json!({"base_resp": {"status_code": 0}})).is_err());
    }
}
